import assert from "node:assert/strict";
import test from "node:test";
import type { ProjectHarnessPolicy } from "@autopilot/contracts";
import type { Db } from "../../db";
import { configureAccount, openMemoryDb, seedAccounts, seededAccountRows } from "../../db/testing";
import { loadHarnessFallbackOrder, saveAppSettings } from "../app-settings";
import type { AppUpdater } from "../app-update";
import { CommandService } from "../commands";
import { DesignAgentService } from "../design-agent";
import { loadDesignCapabilities, runDesignStage } from "../design-review";
import { PlanningService } from "../planning";
import type { RepoManager } from "../repo-manager";
import { EventStore } from "../store";
import { WorkstreamTurnSource } from "./sources/workstream";
import { harnessAvailability, resolveHarness, resolveHarnessAccount } from "./harness-resolver";
import { HARNESS_SPECS, defaultHarnessFallbackOrder } from "./specs";
import { fakeRepos } from "../testing";

/**
 * Harness resolution matrix, exercised through each surface's real entry
 * point: surface x project policy (allow-list/default) x runtime availability
 * x per-turn override x OpenShell account x follow-up inheritance.
 */

type Caps = Record<string, unknown>;

function caps(adapters: string[], extra: Caps = {}): Caps {
  return {
    adapters,
    models: adapters.map((adapter) => `${adapter}/default`),
    harnesses: adapters
      .filter((adapter) => adapter !== "scripted")
      .map((adapter) => ({ id: adapter, adapter, status: "ready" })),
    ...extra,
  };
}

function withCatalog(adapter: string, models: string[]) {
  return {
    id: adapter,
    adapter,
    status: "ready",
    models: {
      status: "ok",
      models: models.map((id) => ({ id, label: id })),
      stale: false,
      checkedAt: new Date().toISOString(),
      detail: null,
    },
  };
}

const unrestricted: ProjectHarnessPolicy = {
  allowedHarnesses: null,
  defaultHarness: null,
  harnessAccounts: {},
  harnessModels: {},
  autoRouteModels: true,
};

function commandsFor(db: Db): CommandService {
  return new CommandService(db, new EventStore(db), fakeRepos(), {} as AppUpdater);
}

async function seedProject(db: Db, configuration: Record<string, unknown>, runtimeCaps: Caps[]) {
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Checkout','checkout',$1::jsonb)`, [
    JSON.stringify(configuration),
  ]);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, default_branch)
     values ('repo_1','proj_1','web','/tmp/autopilot-test/repo.git','main')`,
  );
  await db.rows(
    `insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings)
     values
       ('prof_native','claude','Native','/Users/me/.claude','CLAUDE_CONFIG_DIR','{}','{}'),
       ('prof_shell','claude','Shell','/Users/me/.claude-shell','CLAUDE_CONFIG_DIR','{}','{"openshell":true}'),
       ('prof_codex','codex','Codex','/Users/me/.codex','CODEX_HOME','{}','{}')`,
  );
  for (const [profile, harness] of [["prof_native", "claude"], ["prof_shell", "claude"], ["prof_codex", "codex"]] as const) {
    await configureAccount(db, profile, harness);
  }
  let index = 0;
  for (const capabilities of runtimeCaps) {
    index += 1;
    await db.rows(
      `insert into runtimes (id, name, status, token, capabilities, last_seen)
       values ($1,$2,'online','token',$3::jsonb, now() - ($4 || ' seconds')::interval)`,
      [`rt_${index}`, `runtime-${index}`, JSON.stringify(capabilities), String(index)],
    );
  }
}

/* ------------------------------------------------------------------ */
/* Workstream                                                          */
/* ------------------------------------------------------------------ */

interface Route {
  adapter?: string;
  model?: string;
  reason?: string;
  error?: string;
}

async function route(
  runtimes: Caps[],
  policy: Partial<ProjectHarnessPolicy>,
  adapter?: string,
  model?: string,
  fallbackOrder?: string[],
): Promise<Route> {
  const rows = runtimes.map((capabilities, index) => ({ name: `runtime-${index + 1}`, capabilities }));
  const settings = fallbackOrder ? [{ key: "harnessFallbackOrder", value: fallbackOrder }] : [];
  const db = {
    rows: async (sql: string) =>
      sql.includes("from runtimes") ? rows : sql.includes("from app_settings") ? settings : (seededAccountRows(sql) ?? []),
  } as unknown as Db;
  const service = new CommandService(db, {} as EventStore, {} as RepoManager, {} as AppUpdater) as unknown as {
    chooseRouting(adapter?: string, model?: string, policy?: ProjectHarnessPolicy): Promise<Route & { modelReason?: string; mode?: string; fallback?: boolean }>;
  };
  const resolved = await service.chooseRouting(adapter, model, { ...unrestricted, ...policy });
  return "error" in resolved
    ? resolved
    : { adapter: resolved.adapter, model: resolved.model ?? "", reason: resolved.reason };
}

test("workstream: auto-routing, project default and fallback", async () => {
  // The global order (claude, codex, opencode, ...) replaced the old opencode-first preference.
  assert.deepEqual(await route([caps(["opencode", "codex", "claude"])], {}), {
    adapter: "claude",
    model: "claude/default",
    reason: "auto-routed to detected harness on runtime-1",
  });
  assert.equal((await route([caps(["opencode", "codex"])], {})).adapter, "codex");
  assert.equal((await route([caps(["opencode", "mystery"])], {})).adapter, "opencode");
  assert.equal((await route([caps(["dsh"])], {})).adapter, "dsh");
  // An adapter no plugin in effect defines is not offered, whatever a worker reports.
  assert.equal((await route([caps(["mystery"])], {})).adapter, "scripted");
  assert.equal((await route([caps(["claude", "opencode"])], {}, undefined, undefined, ["opencode"])).adapter, "opencode");
  assert.deepEqual(await route([caps(["claude", "codex"])], {}), {
    adapter: "claude",
    model: "claude/default",
    reason: "auto-routed to detected harness on runtime-1",
  });
  assert.deepEqual(await route([caps(["opencode", "claude"])], { allowedHarnesses: ["claude"] }), {
    adapter: "claude",
    model: "claude/default",
    reason: "auto-routed to allowed harness on runtime-1",
  });
  assert.deepEqual(await route([caps(["claude"]), caps(["codex"])], { defaultHarness: "codex" }), {
    adapter: "codex",
    model: "codex/default",
    reason: "project default harness, detected on runtime-2",
  });
  // An offline default falls through to auto-routing.
  assert.deepEqual(await route([caps(["claude"])], { allowedHarnesses: ["claude", "codex"], defaultHarness: "codex" }), {
    adapter: "claude",
    model: "claude/default",
    reason: "auto-routed to allowed harness on runtime-1",
  });
  // A default the project does not allow is ignored.
  assert.equal((await route([caps(["claude", "codex"])], { allowedHarnesses: ["claude"], defaultHarness: "codex" })).adapter, "claude");
});

test("workstream: empty fleets fall back to scripted only when unrestricted", async () => {
  assert.deepEqual(await route([], {}), {
    adapter: "scripted",
    model: "scripted/deterministic",
    reason: "no harness detected; using scripted adapter",
  });
  assert.deepEqual(await route([caps(["scripted"])], {}), {
    adapter: "scripted",
    model: "scripted/deterministic",
    reason: "no harness detected; using scripted adapter",
  });
  assert.deepEqual(await route([], { allowedHarnesses: ["claude", "codex"] }), {
    error: "None of this project's assigned harnesses (claude, codex) is available on an online runtime",
  });
  assert.deepEqual(await route([caps(["claude"])], { allowedHarnesses: [] }), {
    error: "This project has no harness assigned; choose one in its Harnesses tab before creating a task",
  });
});

test("workstream: per-task override", async () => {
  assert.deepEqual(await route([caps(["claude", "codex"])], {}, "codex"), {
    adapter: "codex",
    model: "codex/default",
    reason: "requested adapter, detected on runtime-1",
  });
  assert.deepEqual(await route([], { allowedHarnesses: [] }, "scripted", "scripted/x"), {
    adapter: "scripted",
    model: "scripted/x",
    reason: "explicitly requested adapter",
  });
  assert.deepEqual(await route([caps(["claude", "codex"])], { allowedHarnesses: ["claude"] }, "codex"), {
    error: `"codex" is not assigned to this project (allowed: claude)`,
  });
  assert.deepEqual(await route([caps(["claude", "codex"])], { allowedHarnesses: [] }, "codex"), {
    error: `"codex" is not assigned to this project; choose a harness in its Harnesses tab`,
  });
  assert.deepEqual(await route([caps(["claude"])], {}, "grok"), {
    error: `"grok" is not installed on any online runtime (available: claude)`,
  });
  assert.deepEqual(await route([], {}, "grok"), { error: `"grok" is not installed on any online runtime` });
  assert.deepEqual(
    await route([caps(["claude"], { harnesses: [{ id: "grok", adapter: "grok", status: "broken", detail: "token expired" }] })], {}, "grok"),
    { error: `"grok" is installed but unusable: token expired` },
  );
  assert.deepEqual(
    await route([caps(["claude"], { harnesses: [{ id: "cursor-agent", status: "ready" }] })], {}, "cursor-agent"),
    { error: `"cursor-agent" is detected on a runtime, but no adapter drives it yet (available: claude)` },
  );
});

test("workstream: model resolution", async () => {
  const runtime = caps(["claude"], { harnesses: [withCatalog("claude", ["sonnet", "opus"])] });
  assert.equal((await route([runtime], {}, "claude", "claude/opus")).model, "claude/opus");
  assert.match(
    (await route([runtime], {}, "claude", "claude/nope")).error ?? "",
    /^The requested model cannot be used: .*Choose a supported model in the harness settings\.$/,
  );
  assert.equal((await route([runtime], { harnessModels: { claude: "claude/opus" } })).model, "claude/opus");
  assert.equal((await route([runtime], { harnessModels: { claude: "claude/opus" } }, "claude")).model, "claude/opus");
  assert.match(
    (await route([runtime], { harnessModels: { claude: "claude/nope" } })).error ?? "",
    /^The model saved for this project cannot be used: /,
  );
  // A requested model without a requested harness applies to the resolved one
  // (it used to be ignored, giving "claude/sonnet").
  assert.equal((await route([runtime], {}, undefined, "claude/opus")).model, "claude/opus");
  assert.equal((await route([runtime], { harnessModels: { claude: "claude/sonnet" } }, undefined, "claude/opus")).model, "claude/opus");
  assert.match(
    (await route([runtime], {}, undefined, "claude/nope")).error ?? "",
    /^The requested model cannot be used: "nope" is not a model claude currently reports.*Choose a supported model in the harness settings\.$/,
  );
});

test("every surface applies a requested model to the harness it resolves", async (t) => {
  const runtime = caps(["claude"], { harnesses: [withCatalog("claude", ["sonnet", "opus"])] });
  assert.deepEqual(await route([runtime], {}, undefined, "claude/opus"), {
    adapter: "claude",
    model: "claude/opus",
    reason: "auto-routed to detected harness on runtime-1",
  });
  const planning = await planningFixture(t, {}, [runtime]);
  assert.deepEqual(await planning.send({ model: "claude/opus" }), { adapter: "claude", model: "claude/opus" });
  const design = await designFixture(t, {}, [runtime]);
  assert.deepEqual(await design.enqueue({ model: "claude/opus" }), { harness: "claude", model: "claude/opus" });

  // A model the resolved harness does not report fails in each surface's own wording.
  assert.match((await route([runtime], {}, undefined, "claude/nope")).error ?? "", /^The requested model cannot be used: /);
  assert.match((await planning.send({ model: "claude/nope" })).error ?? "", /^The chosen PM model cannot be used: /);
  assert.match((await design.enqueue({ model: "claude/nope" })).error ?? "", /^"nope" is not a model claude currently reports/);
});

test("workstream: accounts and OpenShell on task creation", async (t) => {
  const create = async (configuration: Record<string, unknown>, runtimeCaps: Caps[], extra: Record<string, unknown> = {}) => {
    const db = await seedAccounts(await openMemoryDb());
    t.after(() => db.close());
    await seedProject(db, configuration, runtimeCaps);
    const result = await commandsFor(db).execute({
      type: "task.create",
      payload: { projectId: "proj_1", repoId: "repo_1", title: "Add checkout", adapter: "claude", ...extra },
    } as any);
    const run = result.ok ? await db.one<any>(`select * from runs where id=$1`, [String(result.result?.runId)]) : null;
    return { result, run };
  };

  const native = await create({ harnessAccounts: { claude: "prof_native" } }, [caps(["claude"])]);
  assert.equal(native.result.ok, true, native.result.error);
  assert.equal(native.run?.profile_id, "prof_native");

  const noGateway = await create({ harnessAccounts: { claude: "prof_shell" } }, [caps(["claude"])]);
  assert.equal(noGateway.result.ok, false);
  assert.match(noGateway.result.error ?? "", /^This profile requests an OpenShell sandbox, but no online runtime reports a usable OpenShell gateway\./);

  const gateway = await create({ harnessAccounts: { claude: "prof_shell" } }, [caps(["claude"], { sandbox: { status: "ready" } })]);
  assert.equal(gateway.result.ok, true, gateway.result.error);
  assert.equal(gateway.run?.profile_id, "prof_shell");

  const missing = await create({ harnessAccounts: { claude: "prof_gone" } }, [caps(["claude"])]);
  assert.equal(
    missing.result.error,
    `The account this project assigns to "claude" no longer exists. Choose another account in the project's Harnesses tab.`,
  );
  const foreign = await create({ harnessAccounts: { claude: "prof_codex" } }, [caps(["claude"])]);
  assert.equal(
    foreign.result.error,
    `The account this project assigns to "claude" belongs to "codex". Update the project's Harnesses tab.`,
  );
  const unknown = await create({}, [caps(["claude"])], { profileId: "prof_gone" });
  assert.equal(unknown.result.error, "Unknown harness profile");
  const wrong = await create({}, [caps(["claude"])], { profileId: "prof_codex" });
  assert.equal(wrong.result.error, `Profile belongs to "codex" but this task routes to "claude"`);
});

async function seedWorkstream(db: Db, previous: { adapter: string; model: string } | null, imported: Record<string, unknown> | null) {
  await db.rows(
    `insert into workstreams (id, project_id, repo_id, title, branch, imported_session)
     values ('ws_1','proj_1','repo_1','Checkout','agent/checkout',$1::jsonb)`,
    [imported ? JSON.stringify(imported) : null],
  );
  if (previous) {
    await db.rows(
      `insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval, routing)
       values ('task_0','ws_1','First','First','low','completed',false,'{}'::jsonb)`,
    );
    await db.rows(
      `insert into runs (id, task_id, workstream_id, attempt, status, mode, adapter, model)
       values ('run_0','task_0','ws_1',1,'completed','work',$1,$2)`,
      [previous.adapter, previous.model],
    );
  }
}

async function continueWorkstream(db: Db) {
  const service = commandsFor(db) as unknown as {
    startContinuation(workstreamId: string, text: string, actorId: string): Promise<{ ok: boolean; result?: any; error?: string }>;
  };
  const result = await service.startContinuation("ws_1", "Keep going", "user");
  assert.equal(result.ok, true, result.error);
  return db.one<any>(`select adapter, model from runs where id=$1`, [String(result.result.runId)]);
}

test("workstream: follow-ups inherit the previous turn's harness", async (t) => {
  const { db } = await fixtureDb(t);
  await seedProject(db, {}, [caps(["codex"])]);
  await seedWorkstream(db, { adapter: "claude", model: "claude/opus" }, null);
  assert.deepEqual({ ...(await continueWorkstream(db)) }, { adapter: "claude", model: "claude/opus" });

  const imported = await seedAccounts(await openMemoryDb());
  t.after(() => imported.close());
  await seedProject(imported, {}, [caps(["codex"])]);
  await seedWorkstream(imported, null, { id: "c1", harness: "Claude", adapter: "claude", model: "claude/sonnet" });
  assert.deepEqual({ ...(await continueWorkstream(imported)) }, { adapter: "claude", model: "claude/sonnet" });

  const bare = await seedAccounts(await openMemoryDb());
  t.after(() => bare.close());
  await seedProject(bare, {}, [caps(["codex"])]);
  await seedWorkstream(bare, null, null);
  assert.deepEqual({ ...(await continueWorkstream(bare)) }, { adapter: "scripted", model: "scripted/deterministic" });

  const modelless = await seedAccounts(await openMemoryDb());
  t.after(() => modelless.close());
  await seedProject(modelless, {}, [caps(["codex"])]);
  await seedWorkstream(modelless, null, { id: "c1", harness: "Codex", adapter: "codex" });
  // No model is stored, so the harness uses its own default (it used to store "codex/default", which OpenCode rejects).
  assert.deepEqual({ ...(await continueWorkstream(modelless)) }, { adapter: "codex", model: null });
  await modelless.rows(`update runs set status = 'completed'`);
  assert.deepEqual({ ...(await continueWorkstream(modelless)) }, { adapter: "codex", model: null });

  // A legacy empty model is treated the same way.
  const empty = await seedAccounts(await openMemoryDb());
  t.after(() => empty.close());
  await seedProject(empty, {}, [caps(["opencode"])]);
  await seedWorkstream(empty, { adapter: "opencode", model: "" }, null);
  assert.deepEqual({ ...(await continueWorkstream(empty)) }, { adapter: "opencode", model: null });
  const source = new WorkstreamTurnSource(empty, new EventStore(empty), commandsFor(empty), {} as RepoManager, "http://127.0.0.1:0");
  await empty.rows(`update workstreams set repo_id = null`);
  const leased = await source.claimNext("rt_1", ["opencode"]);
  assert.equal(leased?.model, "");
  const routed = await empty.one<any>(`select routing from tasks where id <> 'task_0'`);
  assert.equal(routed?.routing.model, null);
});

test("workstream: a follow-up re-checks the project's harness policy", async (t) => {
  // Previously a follow-up kept "claude" even after the project stopped allowing it.
  const { db } = await fixtureDb(t);
  await seedProject(db, { allowedHarnesses: ["codex"], harnessAccounts: { codex: "prof_codex" } }, [caps(["claude", "codex"])]);
  await seedWorkstream(db, { adapter: "claude", model: "claude/opus" }, null);
  const service = commandsFor(db) as unknown as {
    startContinuation(workstreamId: string, text: string, actorId: string): Promise<{ ok: boolean; result?: any; error?: string }>;
  };
  const result = await service.startContinuation("ws_1", "Keep going", "user");
  assert.equal(result.ok, true, result.error);
  const run = await db.one<any>(`select adapter, model, profile_id, task_id from runs where id=$1`, [result.result.runId]);
  assert.deepEqual({ ...run }, { adapter: "codex", model: "codex/default", profile_id: "prof_codex", task_id: result.result.taskId });
  const notice = `"claude" is no longer assigned to this project, so this follow-up runs on "codex" instead.`;
  const task = await db.one<any>(`select routing from tasks where id=$1`, [result.result.taskId]);
  assert.deepEqual(task?.routing.reasons, [
    "follow-up message",
    notice,
    "Jev is not configured for this project; using the harness default.",
  ]);
  const progress = await db.rows<any>(`select payload from events where workstream_id='ws_1' and type='run.progress'`);
  assert.deepEqual(progress.map((event) => event.payload), [{ runId: result.result.runId, message: notice }]);

  const stranded = await seedAccounts(await openMemoryDb());
  t.after(() => stranded.close());
  await seedProject(stranded, { allowedHarnesses: ["codex"] }, [caps(["claude"])]);
  await seedWorkstream(stranded, { adapter: "claude", model: "claude/opus" }, null);
  const failed = await (commandsFor(stranded) as unknown as typeof service).startContinuation("ws_1", "Keep going", "user");
  assert.deepEqual(failed, {
    ok: false,
    error: "None of this project's assigned harnesses (codex) is available on an online runtime",
  });
  assert.equal((await stranded.rows(`select id from runs`)).length, 1);

  const allowed = await seedAccounts(await openMemoryDb());
  t.after(() => allowed.close());
  await seedProject(allowed, { allowedHarnesses: ["claude"] }, [caps(["codex"])]);
  await seedWorkstream(allowed, { adapter: "claude", model: "claude/opus" }, null);
  assert.deepEqual({ ...(await continueWorkstream(allowed)) }, { adapter: "claude", model: "claude/opus" });
});

test("workstream: a retry never queues on a harness the project disabled since", async (t) => {
  const retry = async (configuration: Record<string, unknown>, defaults?: Record<string, unknown>) => {
    const db = await seedAccounts(await openMemoryDb());
    t.after(() => db.close());
    await seedProject(db, configuration, [caps(["claude", "codex"])]);
    if (defaults) assert.equal((await saveAppSettings(db, { harnessDefaults: defaults })).ok, true);
    await seedWorkstream(db, { adapter: "claude", model: "claude/opus" }, null);
    await db.rows(`update runs set status = 'failed'`);
    const service = commandsFor(db) as unknown as {
      retryTask(runId: string, actorId: string): Promise<{ ok: boolean; result?: any; error?: string }>;
    };
    const result = await service.retryTask("run_0", "user");
    assert.equal(result.ok, true, result.error);
    return db.one<any>(`select adapter, profile_id from runs where attempt = 2`);
  };
  // Disabled on the project, and disabled in the global defaults the project inherits.
  assert.deepEqual({ ...(await retry({ allowedHarnesses: ["codex"] })) }, { adapter: "codex", profile_id: "acct_codex" });
  assert.deepEqual({ ...(await retry({}, { allowedHarnesses: ["codex"] })) }, { adapter: "codex", profile_id: "acct_codex" });
  // Still allowed: the retry keeps the harness it ran on.
  assert.equal((await retry({ allowedHarnesses: ["claude", "codex"] }))?.adapter, "claude");
});

test("workstream: a follow-up re-checks the account it inherits at send", async (t) => {
  const followUp = async (profileId: string, configuration: Record<string, unknown>, runtimeCaps: Caps[] = [caps(["claude"])]) => {
    const db = await seedAccounts(await openMemoryDb());
    t.after(() => db.close());
    await seedProject(db, configuration, runtimeCaps);
    await seedWorkstream(db, { adapter: "claude", model: "claude/opus" }, null);
    await db.rows(`update runs set profile_id = $1`, [profileId]);
    const service = commandsFor(db) as unknown as {
      startContinuation(workstreamId: string, text: string, actorId: string): Promise<{ ok: boolean; result?: any; error?: string }>;
    };
    const result = await service.startContinuation("ws_1", "Keep going", "user");
    if (!result.ok) return { error: result.error };
    return { profile: (await db.one<any>(`select profile_id from runs where id = $1`, [result.result.runId]))?.profile_id };
  };
  assert.deepEqual(await followUp("prof_native", { harnessAccounts: { claude: "prof_native" } }), { profile: "prof_native" });
  // Each of these used to queue a run that kept the stale account.
  assert.deepEqual(await followUp("prof_gone", { harnessAccounts: { claude: "prof_gone" } }), {
    error: `The account this project assigns to "claude" no longer exists. Choose another account in the project's Harnesses tab.`,
  });
  assert.deepEqual(await followUp("prof_codex", {}), { error: `Profile belongs to "codex" but this task routes to "claude"` });
  assert.match((await followUp("prof_shell", {})).error ?? "", /^This profile requests an OpenShell sandbox, but no online runtime reports a usable OpenShell gateway\./);
});

test("workstream: a queued run re-checks policy, account and OpenShell at lease time", async (t) => {
  const lease = async (profileId: string | null, after: Record<string, unknown> | null, removeProfile = false) => {
    const db = await seedAccounts(await openMemoryDb());
    t.after(() => db.close());
    await seedProject(db, { harnessAccounts: { claude: "prof_native" } }, [caps(["claude"])]);
    await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1','proj_1','Checkout','agent/checkout')`);
    await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1','ws_1','Task')`);
    await db.rows(`insert into runs (id, task_id, workstream_id, adapter, model, profile_id, status) values ('run_1','task_1','ws_1','claude','claude/opus',$1,'queued')`, [profileId]);
    if (after) await db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [JSON.stringify(after)]);
    if (removeProfile) await db.rows(`delete from harness_profiles where id = $1`, [profileId]);
    const store = new EventStore(db);
    const source = new WorkstreamTurnSource(db, store, commandsFor(db), {} as RepoManager, "http://127.0.0.1:0");
    const leased = await source.claimNext("rt_1", ["claude"]);
    if (leased) return { leased: leased.runId, profile: (leased.profile as { configDirEnv?: string } | null)?.configDirEnv ?? null };
    const run = await db.one<any>(`select status, error from runs where id = 'run_1'`);
    return { ...run };
  };
  assert.deepEqual(await lease("prof_native", null), { leased: "run_1", profile: "CLAUDE_CONFIG_DIR" });
  // A run always carries its account; one queued without it is refused rather than run on a machine's own sign-in.
  assert.deepEqual(await lease(null, null), {
    status: "failed",
    error: `This run was queued without an account for "claude". Send it again to run on a configured account.`,
  });
  // Each of these used to lease and run with the harness or account the project had dropped.
  assert.deepEqual(await lease("prof_native", { allowedHarnesses: ["codex"] }), {
    status: "failed",
    error: `"claude" is no longer assigned to this project. Assign it in the project's Harnesses tab, or send a follow-up to run on an assigned harness.`,
  });
  assert.deepEqual(await lease("prof_native", null, true), {
    status: "failed",
    error: `The account this project assigns to "claude" no longer exists. Choose another account in the project's Harnesses tab.`,
  });
  assert.deepEqual(await lease("prof_shell", null), {
    status: "failed",
    error:
      "This profile requests an OpenShell sandbox, but no online runtime reports a usable OpenShell gateway. " +
      "Install it from the harness panel's OpenShell row (or run NVIDIA's installer and confirm " +
      "`openshell status` succeeds), or turn the setting off.",
  });
});

/* ------------------------------------------------------------------ */
/* Planning                                                            */
/* ------------------------------------------------------------------ */

/**
 * A seeded database closed when the test ends, or earlier by `done`. Each is a
 * PGlite instance; a test that tries a dozen configurations closes each as it
 * goes, or CI's runner is killed for memory.
 */
async function fixtureDb(t: { after: (fn: () => unknown) => void }) {
  const db = await seedAccounts(await openMemoryDb());
  let closing: Promise<void> | undefined;
  const done = () => (closing ??= db.close());
  t.after(done);
  return { db, done };
}

/** Use a fixture once and close it straight away. */
async function once<F extends { done: () => Promise<void> }, R>(fixture: Promise<F>, use: (f: F) => Promise<R>): Promise<R> {
  const opened = await fixture;
  try {
    return await use(opened);
  } finally {
    await opened.done();
  }
}

async function planningFixture(t: { after: (fn: () => unknown) => void }, configuration: Record<string, unknown>, runtimeCaps: Caps[]) {
  const { db, done } = await fixtureDb(t);
  await seedProject(db, configuration, runtimeCaps);
  const store = new EventStore(db);
  const service = new PlanningService(db, store, new CommandService(db, store, {} as any, {} as any), "/tmp/autopilot-pm-tests", "http://localhost");
  const send = async (input: Record<string, unknown> = {}) => {
    const conversation = await service.create("proj_1");
    try {
      const { turnId } = await service.message(conversation.id, { text: "Plan", requestId: "r1", ...input });
      const turn = await db.one<any>(`select adapter, model from chat_turns where id=$1`, [turnId]);
      return { adapter: String(turn?.adapter), model: String(turn?.model) };
    } catch (err) {
      return { error: err instanceof Error ? err.message : String(err) };
    }
  };
  return { db, service, send, done };
}

test("planning: fallback order, defaults and the PM setting", async (t) => {
  // The global order (claude, codex, opencode, ...) replaced the old codex-first PM order.
  assert.deepEqual(await once(planningFixture(t, {}, [caps(["opencode", "claude", "codex"])]), (f) => f.send()), {
    adapter: "claude",
    model: "claude/default",
  });
  assert.equal((await once(planningFixture(t, {}, [caps(["opencode", "codex"])]), (f) => f.send())).adapter, "codex");
  assert.equal((await once(planningFixture(t, {}, [caps(["opencode", "grok"])]), (f) => f.send())).adapter, "opencode");
  assert.equal((await once(planningFixture(t, {}, [caps(["mystery", "grok"])]), (f) => f.send())).adapter, "grok");
  assert.equal((await once(planningFixture(t, {}, [caps(["dsh"])]), (f) => f.send())).adapter, "dsh");
  assert.equal(
    (await once(planningFixture(t, { allowedHarnesses: ["opencode"] }, [caps(["codex", "opencode"])]), (f) => f.send())).adapter,
    "opencode",
  );
  assert.equal(
    (await once(planningFixture(t, { defaultHarness: "claude" }, [caps(["codex", "claude"])]), (f) => f.send())).adapter,
    "claude",
  );
  assert.equal(
    (await once(planningFixture(t, { defaultHarness: "claude", planning: { adapter: "opencode" } }, [caps(["codex", "claude", "opencode"])]), (f) => f.send())).adapter,
    "opencode",
  );
  assert.deepEqual(await once(planningFixture(t, { planning: { adapter: "grok" } }, [caps(["codex"])]), (f) => f.send()), {
    error: "The configured PM harness (grok) is not available on an online runtime.",
  });
  assert.deepEqual(await once(planningFixture(t, {}, []), (f) => f.send()), {
    error: "No supported PM harness is available. Connect a runtime and allow a harness in the project's Harnesses settings.",
  });
  assert.deepEqual(await once(planningFixture(t, {}, [caps(["scripted"])]), (f) => f.send()), {
    error: "No supported PM harness is available. Connect a runtime and allow a harness in the project's Harnesses settings.",
  });
  assert.deepEqual(await once(planningFixture(t, { allowedHarnesses: ["claude"] }, [caps(["codex"])]), (f) => f.send()), {
    error: "No supported PM harness is available. Connect a runtime and allow a harness in the project's Harnesses settings.",
  });
});

test("planning: per-turn override", async (t) => {
  const f = await planningFixture(t, { allowedHarnesses: ["codex", "claude"], planning: { adapter: "codex" } }, [caps(["codex", "claude", "opencode"])]);
  assert.equal((await f.send({ adapter: "claude" })).adapter, "claude");
  assert.deepEqual(await f.send({ adapter: "opencode" }), {
    error: "The chosen PM harness (opencode) is not available on an online runtime or is not allowed by this project.",
  });
  assert.deepEqual(await f.send({ adapter: "grok" }), {
    error: "The chosen PM harness (grok) is not available on an online runtime or is not allowed by this project.",
  });
});

test("planning: model resolution", async (t) => {
  const runtime = caps(["codex", "claude"], {
    harnesses: [withCatalog("codex", ["gpt", "mini"]), withCatalog("claude", ["sonnet", "opus"])],
  });
  const f = await planningFixture(t, { harnessModels: { claude: "claude/opus" }, planning: { adapter: "codex", model: "codex/mini" } }, [runtime]);
  assert.deepEqual(await f.send(), { adapter: "codex", model: "codex/mini" });
  // A PM model saved for another harness is not carried across an override.
  assert.deepEqual(await f.send({ adapter: "claude" }), { adapter: "claude", model: "claude/opus" });
  assert.deepEqual(await f.send({ adapter: "claude", model: "claude/sonnet" }), { adapter: "claude", model: "claude/sonnet" });
  assert.match((await f.send({ model: "codex/nope" })).error ?? "", /^The chosen PM model cannot be used: /);

  const saved = await planningFixture(t, { harnessModels: { claude: "claude/nope" } }, [runtime]);
  assert.match(
    (await saved.send()).error ?? "",
    /^The model saved for this project's PM harness is no longer supported: .*Update it in Project manager settings\.$/,
  );
  const fallback = await planningFixture(t, {}, [runtime]);
  assert.deepEqual(await fallback.send(), { adapter: "claude", model: "claude/sonnet" });
  // Unlike workstreams, a requested model applies without a requested harness.
  assert.deepEqual(await fallback.send({ model: "claude/opus" }), { adapter: "claude", model: "claude/opus" });
});

test("planning: account, OpenShell and policy are checked at send and again at lease time", async (t) => {
  const openShell =
    "PM conversations currently require a native harness account; the selected account requires OpenShell. Choose a native account in the project's Harnesses settings.";
  const account = "The project's PM harness account is missing or belongs to another harness. Update the project's Harnesses settings.";
  // These used to queue the turn and only fail it at lease time.
  assert.deepEqual(await once(planningFixture(t, { harnessAccounts: { claude: "prof_shell" } }, [caps(["claude"])]), (f) => f.send()), { error: openShell });
  assert.deepEqual(await once(planningFixture(t, { harnessAccounts: { claude: "prof_codex" } }, [caps(["claude"])]), (f) => f.send()), { error: account });
  assert.deepEqual(await once(planningFixture(t, { harnessAccounts: { claude: "prof_gone" } }, [caps(["claude"])]), (f) => f.send()), { error: account });

  const lease = async (after: Record<string, unknown> | null) => {
    const f = await planningFixture(t, { harnessAccounts: { claude: "prof_native" } }, [caps(["claude"])]);
    const sent = await f.send();
    assert.equal("error" in sent, false);
    if (after) await f.db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [JSON.stringify(after)]);
    try {
      const leased = await f.service.lease("rt_1", ["claude"]);
      return { profile: (leased?.profile as { sourcePath?: string } | null | undefined)?.sourcePath ?? null };
    } catch (err) {
      const turn = await f.db.one<any>(`select status, error from chat_turns where surface = 'planning'`);
      return { error: err instanceof Error ? err.message : String(err), turn: { ...turn } };
    }
  };
  assert.deepEqual(await lease(null), { profile: "/Users/me/.claude" });
  const failed = (error: string) => ({ error, turn: { status: "failed", error: `Error: ${error}` } });
  assert.deepEqual(await lease({ harnessAccounts: { claude: "prof_shell" } }), failed(openShell));
  assert.deepEqual(await lease({ harnessAccounts: { claude: "prof_codex" } }), failed(account));
  assert.deepEqual(
    await lease({ allowedHarnesses: ["codex"] }),
    failed("The queued PM harness is no longer allowed by this project."),
  );
});

test("planning: each turn resolves afresh instead of inheriting", async (t) => {
  const f = await planningFixture(t, {}, [caps(["opencode", "codex"])]);
  const conversation = await f.service.create("proj_1");
  const first = await f.service.message(conversation.id, { text: "One", requestId: "a" });
  await f.db.rows(`update chat_turns set status='completed' where id=$1`, [first.turnId]);
  await f.db.rows(`update runtimes set capabilities=$1::jsonb`, [JSON.stringify(caps(["opencode"]))]);
  const second = await f.service.message(conversation.id, { text: "Two", requestId: "b" });
  const turns = await f.db.rows<any>(`select id, adapter from chat_turns where conversation_id=$1`, [conversation.id]);
  assert.equal(turns.find((turn) => turn.id === first.turnId)?.adapter, "codex");
  assert.equal(turns.find((turn) => turn.id === second.turnId)?.adapter, "opencode");
});

/* ------------------------------------------------------------------ */
/* Design                                                              */
/* ------------------------------------------------------------------ */

async function designFixture(t: { after: (fn: () => unknown) => void }, configuration: Record<string, unknown>, runtimeCaps: Caps[]) {
  const { db, done } = await fixtureDb(t);
  await seedProject(db, configuration, runtimeCaps);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_source','proj_1','Review the checkout empty state','Users need clearer next steps','backlog',0)`,
  );
  const commands = commandsFor(db);
  const started = await commands.execute({
    type: "design.review.start",
    payload: {
      projectId: "proj_1",
      projectTaskId: "ptask_source",
      title: "Design the checkout review surface",
      brief: "# Checkout review\n\n## Problem\nNo review place.\n\n## Success criteria\n- Approve a brief.\n\n## Non-goals\n- None.",
      mode: "annotated-spec",
    },
  } as any);
  assert.equal(started.ok, true, started.error);
  const reviewId = String((started.result as any).review.id);
  const captured: Array<{ harness: string; model: string | null }> = [];
  const execution = { enqueue: async (request: { harness: string; model: string | null }) => void captured.push(request) };
  const enqueue = async (extra: { harness?: string; model?: string } = {}) => {
    const result = await runDesignStage(db, { reviewId, stage: "brief", ...extra }, execution);
    const last = captured.at(-1)!;
    return result.ok ? { harness: last.harness, model: last.model } : { error: result.error };
  };
  const reason = async (extra: { harness?: string } = {}) => {
    const result = await runDesignStage(db, { reviewId, stage: "brief", ...extra });
    return result.ok ? String(result.version?.harnessReason) : `error: ${result.error}`;
  };
  return { db, reviewId, enqueue, reason, done };
}

test("design: qualified harnesses, project default and override", async (t) => {
  const f = await designFixture(t, {}, [caps(["codex", "claude"])]);
  // Qualified harnesses keep catalog order, not runtime order.
  assert.deepEqual(await f.enqueue(), { harness: "claude", model: null });
  assert.equal(await f.reason(), "Auto-selected Claude Code: first qualified harness for Annotated low-fi spec.");
  assert.equal((await f.enqueue({ harness: "codex" })).harness, "codex");
  assert.match(await f.reason({ harness: "codex" }), /^User override: Codex CLI chosen for Brief \(Annotated low-fi spec\)\.$/);
  assert.deepEqual(await f.enqueue({ harness: "grok" }), {
    error: `"grok" is not a qualified design harness; choose one of: claude, codex. A harness qualifies when an online, approved computer has it installed (Settings → Computers) and the project allows it.`,
  });

  const preferred = await designFixture(t, { defaultHarness: "codex" }, [caps(["claude", "codex"])]);
  assert.equal((await preferred.enqueue()).harness, "codex");
  assert.equal(await preferred.reason(), "Project default harness Codex CLI is qualified for Annotated low-fi spec.");

  const restricted = await designFixture(t, { allowedHarnesses: ["codex"] }, [caps(["claude", "codex"])]);
  assert.equal((await restricted.enqueue()).harness, "codex");
  assert.deepEqual(await restricted.enqueue({ harness: "claude" }), {
    error: `"claude" is not a qualified design harness; choose one of: codex. A harness qualifies when an online, approved computer has it installed (Settings → Computers) and the project allows it.`,
  });
});

test("every surface needs an adapter on an online runtime to count a harness as ready", async (t) => {
  // "claude" reports itself ready, but only "codex" has an adapter on the runtime.
  const runtime = caps(["codex"], { harnesses: [{ id: "claude", adapter: "claude", status: "ready" }, { id: "codex", adapter: "codex", status: "ready" }] });
  assert.equal((await route([runtime], {})).adapter, "codex");
  assert.match((await route([runtime], {}, "claude")).error ?? "", /^"claude" is not installed on any online runtime/);
  assert.equal((await once(planningFixture(t, {}, [runtime]), (f) => f.send())).adapter, "codex");
  // Design used to qualify "claude" from its reported status alone and picked it first.
  const design = await designFixture(t, {}, [runtime]);
  assert.deepEqual(await design.enqueue(), { harness: "codex", model: null });
  assert.deepEqual(await design.enqueue({ harness: "claude" }), {
    error: `"claude" is not a qualified design harness; choose one of: codex. A harness qualifies when an online, approved computer has it installed (Settings → Computers) and the project allows it.`,
  });
  const claude = (await loadDesignCapabilities(design.db, "proj_1")).harnesses.find((harness) => harness.adapter === "claude");
  assert.deepEqual(
    { status: claude?.status, reason: claude?.reason },
    { status: "missing", reason: "Detected on a runtime, but no adapter drives it yet." },
  );
});

test("design: model resolution", async (t) => {
  const runtime = caps(["claude"], { harnesses: [withCatalog("claude", ["sonnet", "opus"])] });
  const f = await designFixture(t, { harnessModels: { claude: "claude/opus" } }, [runtime]);
  assert.deepEqual(await f.enqueue({ model: "claude/sonnet" }), { harness: "claude", model: "claude/sonnet" });
  // The project's saved model applies to design stages too (it used to send null).
  assert.deepEqual(await f.enqueue(), { harness: "claude", model: "claude/opus" });
  assert.match((await f.enqueue({ model: "claude/nope" })).error ?? "", /^"nope" is not a model claude currently reports/);

  // With nothing saved the harness still picks its own default.
  const unsaved = await designFixture(t, {}, [runtime]);
  assert.deepEqual(await unsaved.enqueue(), { harness: "claude", model: null });
  const stale = await designFixture(t, { harnessModels: { claude: "claude/nope" } }, [runtime]);
  assert.match(
    (await stale.enqueue()).error ?? "",
    /^The model saved for this project cannot be used for design: "nope" is not a model claude currently reports/,
  );
});

test("every surface applies the project's saved model for the resolved harness", async (t) => {
  const runtime = caps(["claude"], { harnesses: [withCatalog("claude", ["sonnet", "opus"])] });
  const saved = { harnessModels: { claude: "claude/opus" } };
  assert.equal((await route([runtime], saved)).model, "claude/opus");
  assert.deepEqual(await once(planningFixture(t, saved, [runtime]), (f) => f.send()), { adapter: "claude", model: "claude/opus" });
  assert.deepEqual(await once(designFixture(t, saved, [runtime]), (f) => f.enqueue()), { harness: "claude", model: "claude/opus" });
});

test("design: account, OpenShell and policy are checked at send and again at lease time", async (t) => {
  const openShell = "Design stages require a native harness account. Choose a native account in project Harnesses settings.";
  const account = "The project's design harness account is missing or belongs to another harness.";
  // These used to queue the stage and only fail it at lease time.
  for (const [profile, error] of [["prof_shell", openShell], ["prof_codex", account], ["prof_gone", account]]) {
    const f = await designFixture(t, { harnessAccounts: { claude: profile } }, [caps(["claude"])]);
    assert.deepEqual(await f.enqueue(), { error });
    const review = await f.db.one<any>(`select status, last_error from design_reviews where id = $1`, [f.reviewId]);
    assert.deepEqual({ ...review }, { status: "blocked", last_error: error });
  }

  const lease = async (after: Record<string, unknown> | null) => {
    const f = await designFixture(t, { harnessAccounts: { claude: "prof_native" } }, [caps(["claude"])]);
    const agent = new DesignAgentService(f.db, new EventStore(f.db), "/tmp/autopilot-design-tests");
    const enqueued = await runDesignStage(f.db, { reviewId: f.reviewId, stage: "brief" }, agent.execution);
    assert.equal(enqueued.ok, true, enqueued.error);
    if (after) await f.db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [JSON.stringify(after)]);
    const leased = await agent.lease("rt_1", ["claude"]);
    if (leased) return { profile: (leased.profile as { sourcePath?: string } | null)?.sourcePath ?? null };
    const job = await f.db.one<any>(`select status, error from chat_turns where surface = 'design' order by created_at desc limit 1`);
    return { ...job };
  };
  assert.deepEqual(await lease(null), { profile: "/Users/me/.claude" });
  assert.deepEqual(await lease({ harnessAccounts: { claude: "prof_shell" } }), { status: "failed", error: openShell });
  assert.deepEqual(await lease({ harnessAccounts: { claude: "prof_codex" } }), { status: "failed", error: account });
  assert.deepEqual(await lease({ allowedHarnesses: ["codex"] }), {
    status: "failed",
    error: "This design harness is no longer allowed by the project.",
  });
});

test("every surface follows the one global fallback order from app settings", async (t) => {
  const order = async (db: Db, value: string[]) =>
    db.rows(`insert into app_settings (key, value, updated_at) values ('harnessFallbackOrder',$1::jsonb,now())`, [JSON.stringify(value)]);
  const runtime = [caps(["claude", "codex", "opencode"])];

  assert.equal((await route(runtime, {}, undefined, undefined, ["codex"])).adapter, "codex");

  const planning = await planningFixture(t, {}, runtime);
  await order(planning.db, ["codex"]);
  assert.equal((await planning.send()).adapter, "codex");

  const design = await designFixture(t, {}, runtime);
  assert.equal((await design.enqueue()).harness, "claude");
  await order(design.db, ["codex"]);
  assert.equal((await design.enqueue()).harness, "codex");
  assert.equal(await design.reason(), "Auto-selected Codex CLI: first qualified harness for Annotated low-fi spec.");
  // Qualification still applies first: an order naming an unqualified harness falls through.
  await design.db.rows(`update app_settings set value=$1::jsonb where key='harnessFallbackOrder'`, [JSON.stringify(["grok", "codex"])]);
  assert.equal((await design.enqueue()).harness, "codex");
});

test("the global fallback order is saved through app settings", async (t) => {
  const { db } = await fixtureDb(t);
  assert.deepEqual(await loadHarnessFallbackOrder(db), defaultHarnessFallbackOrder());
  assert.deepEqual(defaultHarnessFallbackOrder().slice(0, 3), ["claude", "codex", "opencode"]);
  const saved = await commandsFor(db).execute({
    type: "app.settings.update",
    payload: { harnessFallbackOrder: ["codex", " claude ", "codex"] },
  } as any);
  assert.equal(saved.ok, true, saved.error);
  assert.deepEqual(await loadHarnessFallbackOrder(db), ["codex", "claude"]);
  assert.equal((await saveAppSettings(db, { harnessFallbackOrder: [] })).ok, true);
  assert.deepEqual(await loadHarnessFallbackOrder(db), defaultHarnessFallbackOrder());
  assert.equal(
    (await saveAppSettings(db, { harnessFallbackOrder: "codex" as unknown as string[] })).error,
    "harnessFallbackOrder must be a list of harness ids",
  );
});

/* ------------------------------------------------------------------ */
/* Configured accounts                                                 */
/* ------------------------------------------------------------------ */

test("a harness is routed to only when it has a configured account", async () => {
  const runtimes = [{ name: "runtime-1", capabilities: caps(["claude", "codex", "opencode"]) }];
  const accounts = new Map([["codex", ["acct_codex"]]]);
  const availability = harnessAvailability(runtimes, accounts);
  assert.deepEqual([...availability.ready.keys()], ["codex"]);
  assert.deepEqual([...availability.withoutAccount].sort(), ["claude", "opencode"]);

  const resolve = (request: { adapter?: string }, policy: Partial<ProjectHarnessPolicy> = {}) =>
    resolveHarness(HARNESS_SPECS.workstream, { ...unrestricted, ...policy }, request, availability);
  // Claude leads the fallback order and is the project default, but only Codex has an account.
  const auto = resolve({}, { defaultHarness: "claude" });
  assert.equal("error" in auto ? auto.error : auto.adapter, "codex");
  assert.deepEqual(resolve({ adapter: "claude" }), {
    error: `"claude" has no account set up. Add one in Settings → Accounts, then try again.`,
  });
  // No account anywhere: an unrestricted project still falls back to the scripted double, a restricted one says why.
  const none = harnessAvailability(runtimes, new Map());
  const scripted = resolveHarness(HARNESS_SPECS.workstream, unrestricted, {}, none);
  assert.equal("error" in scripted ? scripted.error : scripted.adapter, "scripted");
  assert.ok("error" in resolveHarness(HARNESS_SPECS.workstream, { ...unrestricted, allowedHarnesses: ["claude"] }, {}, none));
});

test("a run resolves to a configured account: the one named, the project's, else the harness's first", async () => {
  const profiles: Record<string, { harnessId: string; settings: Record<string, unknown> }> = {
    acct_a: { harnessId: "claude", settings: {} },
    acct_b: { harnessId: "claude", settings: {} },
    imported: { harnessId: "claude", settings: {} },
  };
  const load = async (id: string) => profiles[id] ?? null;
  const accounts = new Map([["claude", ["acct_a", "acct_b"]]]);
  const pick = async (input: { explicitProfileId?: string | null; projectProfileId: string | null }, adapter = "claude") => {
    const result = await resolveHarnessAccount(HARNESS_SPECS.workstream, { adapter, ...input }, load, accounts);
    return "error" in result ? result.error : result.profileId;
  };
  assert.equal(await pick({ explicitProfileId: "acct_b", projectProfileId: "acct_a" }), "acct_b");
  assert.equal(await pick({ projectProfileId: "acct_b" }), "acct_b");
  assert.equal(await pick({ projectProfileId: null }), "acct_a");
  // A config imported from one computer, with no stored credential, is not an account a run may use.
  assert.match(String(await pick({ projectProfileId: "imported" })), /has no working stored credential/);
  assert.equal(await pick({ projectProfileId: null }, "codex"), `"codex" has no account set up. Add one in Settings → Accounts, then try again.`);
  // The scripted double has no account.
  assert.equal(await pick({ projectProfileId: null }, "scripted"), null);
});
