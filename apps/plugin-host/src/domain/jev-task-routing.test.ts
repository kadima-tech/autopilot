import assert from "node:assert/strict";
import test from "node:test";
import type { Db } from "../db";
import { openMemoryDb, seedAccounts } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { EventStore } from "./store";
import type { JevDeps } from "./jev-routing";
import { fakeRepos } from "./testing";

/**
 * The end-to-end routing contract: Jev picks among the active harness's live
 * models, explicit/saved choices win, routing-off keeps saved choices, and
 * every failure still starts work with a visible, recorded fallback.
 */

function caps(models: string[] = ["sonnet", "opus"]) {
  return {
    adapters: ["claude"],
    models: ["claude/default"],
    harnesses: [
      {
        id: "claude",
        adapter: "claude",
        status: "ready",
        models: {
          status: "ok",
          models: models.map((id) => ({ id, label: id })),
          stale: false,
          checkedAt: new Date().toISOString(),
          detail: null,
        },
      },
    ],
  };
}

async function seed(db: Db, configuration: Record<string, unknown> = {}, models?: string[]) {
  await db.rows(
    `insert into projects (id, name, slug, configuration) values ('proj_1','Checkout','checkout',$1::jsonb)`,
    [JSON.stringify(configuration)],
  );
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, default_branch)
     values ('repo_1','proj_1','web','/tmp/autopilot-test/repo.git','main')`,
  );
  await db.rows(
    `insert into runtimes (id,name,status,token,capabilities,last_seen)
     values ('rt_1','runtime-1','online','token',$1::jsonb,now())`,
    [JSON.stringify(caps(models))],
  );
}

function service(db: Db, deps: JevDeps) {
  const commands = new CommandService(db, new EventStore(db), fakeRepos(), {} as AppUpdater);
  commands.attachModelRouting({ env: {}, ...deps });
  return commands;
}

function jevAnswer(choice: string, confidence = 0.8) {
  return {
    code: 0,
    message: "ok",
    data: {
      result: {
        answers: {
          model: { type: "choice", choice, probabilities: { [choice]: confidence }, confidence },
          task_kind: { type: "choice", choice: "implementation", confidence: 1 },
        },
        usage: { input_tokens: 0, output_tokens: 0 },
        elapsedMs: 5,
      },
      creditsUsed: 1,
    },
  };
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
}

async function storeKey(db: Db) {
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, enabled, config)
     values ('int_jev','proj_1','jev','Jev',true,'{"apiKey":"sk-jev-task-secret"}'::jsonb)`,
  );
}

async function create(db: Db, deps: JevDeps, extra: Record<string, unknown> = {}) {
  const result = await service(db, deps).execute({
    type: "task.create",
    payload: { projectId: "proj_1", repoId: "repo_1", title: "Add checkout", objective: "Fix the cart", adapter: "claude", ...extra },
  } as any);
  const task = result.ok ? await db.one<any>(`select * from tasks where id=$1`, [String(result.result?.taskId)]) : null;
  const run = result.ok ? await db.one<any>(`select * from runs where id=$1`, [String(result.result?.runId)]) : null;
  const event = result.ok
    ? await db.one<any>(`select payload from events where type='routing.decided' and workstream_id=$1`, [String(result.result?.workstreamId)])
    : null;
  return { result, task, run, event };
}

test("Jev chooses a model from the active harness's live list and records why", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  await storeKey(db);
  const captured: RequestInit[] = [];
  const { result, task, run, event } = await create(db, {
    fetchImpl: (async (_url: string, init?: RequestInit) => {
      captured.push(init ?? {});
      return json(jevAnswer("opus", 0.91));
    }) as unknown as typeof fetch,
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(run?.adapter, "claude");
  assert.equal(run?.model, "claude/opus");
  assert.equal(task?.routing.mode, "auto");
  assert.equal(task?.routing.routedBy, "jev");
  assert.equal(task?.routing.fallback, false);
  assert.equal(task?.routing.confidence, 0.91);
  assert.match(task?.routing.reasons.join(" "), /Jev chose opus.*confidence 91%/i);
  assert.equal(event?.payload.mode, "auto");
  assert.equal(event?.payload.modelReason, task?.routing.reasons.at(-1));
  assert.equal(captured.length, 1);
  assert.match(String((captured[0].headers as Record<string, string>).Authorization), /^Bearer sk-jev-task-secret$/);
  assert.equal(JSON.stringify(task?.routing).includes("sk-jev-task-secret"), false);
});

test("an explicit model bypasses Jev and wins", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  await storeKey(db);
  let calls = 0;
  const { result, task, run, event } = await create(db, {
    fetchImpl: (async () => {
      calls += 1;
      return json(jevAnswer("opus"));
    }) as unknown as typeof fetch,
  }, { model: "sonnet" });

  assert.equal(result.ok, true, result.error);
  assert.equal(calls, 0);
  assert.equal(run?.model, "claude/sonnet");
  assert.equal(task?.routing.mode, "explicit");
  assert.equal(task?.routing.routedBy, "explicit");
  assert.equal(event?.payload.overridden, true);
});

test("a project's saved model bypasses Jev and wins", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db, { harnessModels: { claude: "opus" } });
  await storeKey(db);
  let calls = 0;
  const { result, task, run } = await create(db, {
    fetchImpl: (async () => {
      calls += 1;
      return json(jevAnswer("sonnet"));
    }) as unknown as typeof fetch,
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(calls, 0);
  assert.equal(run?.model, "claude/opus");
  assert.equal(task?.routing.mode, "project");
});

test("routing off keeps the saved model choice and does not call Jev", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db, { autoRouteModels: false, harnessModels: { claude: "opus" } });
  await storeKey(db);
  let calls = 0;
  const { result, task, run } = await create(db, {
    fetchImpl: (async () => {
      calls += 1;
      return json(jevAnswer("sonnet"));
    }) as unknown as typeof fetch,
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(calls, 0);
  assert.equal(run?.model, "claude/opus");
  // The saved choice is the attribution, not a Jev call or a fallback.
  assert.equal(task?.routing.mode, "project");
  assert.equal(task?.routing.fallback, false);
  const config = await db.one<any>(`select configuration from projects where id='proj_1'`);
  assert.deepEqual(config.configuration.harnessModels, { claude: "opus" }, "the configured choice is not lost");
});

test("routing off without a saved model records the off mode instead of a silent Jev default", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db, { autoRouteModels: false });
  await storeKey(db);
  let calls = 0;
  const { result, task, run } = await create(db, {
    fetchImpl: (async () => {
      calls += 1;
      return json(jevAnswer("opus"));
    }) as unknown as typeof fetch,
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(calls, 0);
  assert.equal(run?.model, "claude/sonnet");
  assert.equal(task?.routing.mode, "off");
  assert.equal(task?.routing.fallback, false);
  assert.match(task?.routing.reasons.join(" "), /routing is off/i);
});

test("an unconfigured Jev still starts work on the harness default and records the fallback", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  let calls = 0;
  const { result, task, run, event } = await create(db, {
    env: {},
    fetchImpl: (async () => {
      calls += 1;
      return json(jevAnswer("opus"));
    }) as unknown as typeof fetch,
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(calls, 0);
  assert.equal(run?.model, "claude/sonnet", "the live reported model remains the fallback");
  assert.equal(task?.routing.mode, "fallback");
  assert.equal(task?.routing.fallback, true);
  assert.match(task?.routing.fallbackReason, /not configured/i);
  assert.equal(event?.payload.fallback, true);
  assert.match(event?.payload.fallbackReason, /not configured/i);
});

test("an unsupported Jev choice falls back instead of running a model the harness lacks", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  await storeKey(db);
  const { result, task, run } = await create(db, {
    fetchImpl: (async () => json(jevAnswer("retired-model"))) as unknown as typeof fetch,
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(run?.model, "claude/sonnet");
  assert.equal(task?.routing.mode, "fallback");
  assert.match(task?.routing.fallbackReason, /does not currently report/i);
});

test("a slow Jev call is bounded and still starts the run", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  await storeKey(db);
  const started = Date.now();
  const { result, task, run } = await create(db, {
    timeoutMs: 300,
    fetchImpl: ((_url: string, init?: RequestInit) =>
      new Promise((_resolve, reject) => {
        init?.signal?.addEventListener("abort", () =>
          reject(Object.assign(new Error("aborted"), { name: "AbortError" })),
        );
      })) as unknown as typeof fetch,
  });

  assert.equal(result.ok, true, result.error);
  assert.ok(Date.now() - started < 2_000, "task creation stayed within a bounded delay");
  assert.equal(run?.model, "claude/sonnet");
  assert.equal(task?.routing.mode, "fallback");
  assert.match(task?.routing.fallbackReason, /did not answer within 300ms/i);
});

test("a rejected key is visible as a fallback and never leaks into the record", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  await storeKey(db);
  const { result, task, run } = await create(db, {
    fetchImpl: (async () =>
      json({ code: 1, message: "Authorization: Bearer sk-jev-task-secret" }, 401)) as unknown as typeof fetch,
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(run?.model, "claude/sonnet");
  assert.equal(task?.routing.fallback, true);
  assert.match(task?.routing.fallbackReason, /rejected the saved API key/i);
  const serialized = JSON.stringify(task?.routing);
  assert.doesNotMatch(serialized, /sk-jev-task-secret|Bearer/i);
});

test("project.routing.save switches routing off, keeps saved choices, stores/revokes the key without returning it", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db, { harnessModels: { claude: "opus" } });
  const commands = service(db, { env: {} });

  const saved = await commands.execute({
    type: "project.routing.save",
    payload: { projectId: "proj_1", autoRouteModels: false, jevApiKey: "sk-routing-save-secret" },
  } as any);
  assert.equal(saved.ok, true, saved.error);
  const view = saved.result?.routing as any;
  assert.equal(view.autoRouteModels, false);
  assert.equal(view.jev.configured, true);
  assert.equal(view.jev.source, "project");
  assert.equal(JSON.stringify(saved.result).includes("sk-routing-save-secret"), false);

  const configuration = await db.one<any>(`select configuration from projects where id='proj_1'`);
  assert.deepEqual(configuration.configuration.harnessModels, { claude: "opus" });
  assert.equal(configuration.configuration.autoRouteModels, false);

  const revoked = await commands.execute({
    type: "project.routing.save",
    payload: { projectId: "proj_1", jevApiKey: null },
  } as any);
  assert.equal(revoked.ok, true, revoked.error);
  assert.equal((revoked.result?.routing as any).jev.configured, false);
  assert.deepEqual(
    await db.rows(`select * from project_integrations where project_id='proj_1' and provider='jev'`),
    [],
  );
});

/** A runtime whose Codex reports Astra as its default and Sol as a cheaper choice. */
async function seedCodexContinuation(db: Db) {
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, default_branch)
     values ('repo_1','proj_1','web','/tmp/autopilot-test/repo.git','main')`,
  );
  await db.rows(
    `insert into runtimes (id,name,status,token,capabilities,last_seen)
     values ('rt_1','runtime-1','online','token',$1::jsonb,now())`,
    [
      JSON.stringify({
        adapters: ["codex"],
        models: ["codex/default"],
        harnesses: [
          {
            id: "codex",
            adapter: "codex",
            status: "ready",
            models: {
              status: "ok",
              models: [
                { id: "gpt-6-astra", label: "GPT-6-Astra", isDefault: true },
                { id: "gpt-6.1-sol", label: "GPT-6.1-Sol" },
              ],
              stale: false,
              checkedAt: new Date().toISOString(),
              detail: null,
            },
          },
        ],
      }),
    ],
  );
  await db.rows(
    `insert into workstreams (id, project_id, repo_id, title, objective, status, branch, base_branch)
     values ('ws_source','proj_1','repo_1','Canvas spacing','Fix it.','needs_action','agent/canvas','main')`,
  );
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_source','ws_source','Canvas spacing')`);
  await db.rows(
    `insert into runs (id, task_id, workstream_id, status, adapter, model)
     values ('run_source','task_source','ws_source','failed','codex','codex/gpt-6-astra')`,
  );
}

test("continuing in a new workstream runs the Codex model the user selected, not the routed default", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seedCodexContinuation(db);
  await storeKey(db);
  let calls = 0;
  const commands = service(db, {
    fetchImpl: (async () => {
      calls += 1;
      return json({ code: 1, message: "bad key" }, 401);
    }) as unknown as typeof fetch,
  });

  // The native "Continue in new workstream" dialog sends the native model id.
  const result = await commands.execute({
    type: "workstream.forkTranscript",
    payload: { workstreamId: "ws_source", archiveSource: false, model: "gpt-6.1-sol" },
  });

  assert.equal(result.ok, true, result.error);
  const run = await db.one<any>(`select adapter, model from runs where id=$1`, [String(result.result?.runId)]);
  const task = await db.one<any>(`select routing from tasks where id=$1`, [String(result.result?.taskId)]);
  assert.equal(run?.adapter, "codex");
  assert.equal(run?.model, "codex/gpt-6.1-sol", `ran ${run?.model}: ${task?.routing.reasons.join(" · ")}`);
  assert.equal(task?.routing.mode, "explicit");
  assert.equal(calls, 0, "an explicit choice is never sent to Jev");
});

test("continuing keeps the previous run's model on the same harness and drops it on another", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seedCodexContinuation(db);
  await db.rows(`update runs set model = 'codex/gpt-6.1-sol' where id = 'run_source'`);
  const commands = service(db, { env: {} });
  const fork = async (payload: Record<string, unknown>) => {
    const result = await commands.execute({
      type: "workstream.forkTranscript",
      payload: { workstreamId: "ws_source", archiveSource: false, ...payload },
    } as any);
    assert.equal(result.ok, true, result.error);
    return db.one<any>(`select adapter, model from runs where id=$1`, [String(result.result?.runId)]);
  };

  assert.deepEqual(await fork({}), { adapter: "codex", model: "codex/gpt-6.1-sol" });
  assert.deepEqual(await fork({ adapter: "scripted" }), { adapter: "scripted", model: "scripted/deterministic" });
});

test("project.application.save adds, renames and removes project-wide applications", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db, { harnessModels: { claude: "opus" } });
  const commands = service(db, { env: {} });
  const run = (payload: object) => commands.execute({ type: "project.application.save", payload: { projectId: "proj_1", ...payload } } as any);

  const web = await run({ name: "Web app" });
  assert.equal(web.ok, true, web.error);
  const mobile = await run({ name: "Mobile" });
  assert.deepEqual((mobile.result?.applications as any[]).map((app) => app.id), ["web-app", "mobile"]);
  assert.equal((await run({ name: "mobile" })).ok, false, "a duplicate name is refused");
  await run({ applicationId: "mobile", name: "iOS" });
  await run({ applicationId: "web-app", remove: true });
  const row = await db.one<any>(`select configuration from projects where id='proj_1'`);
  assert.deepEqual(row.configuration.applications, [{ id: "mobile", name: "iOS" }]);
  assert.deepEqual(row.configuration.harnessModels, { claude: "opus" }, "other configuration is kept");
  assert.equal((await run({ applicationId: "nope", remove: true })).ok, false);
});
