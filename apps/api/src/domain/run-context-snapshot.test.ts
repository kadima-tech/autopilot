import assert from "node:assert/strict";
import test from "node:test";
import { CREDENTIAL_AEAD_ALGORITHM } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { captureRunContextSnapshot, type CaptureRunContextInput } from "./run-context-snapshot";
import { workstreamTaskSnapshot } from "./run-task-snapshot";

const credential = {
  profileId: "prof_1",
  kind: "api-key",
  envVar: "ANTHROPIC_API_KEY",
  ciphertext: {
    v: 1 as const,
    alg: CREDENTIAL_AEAD_ALGORITHM as "xchacha20poly1305-ietf",
    nonce: "bm9uY2U",
    ciphertext: "c2VjcmV0",
  },
};

const design = {
  reviewId: "review_1",
  versionId: "ver_1",
  version: 2,
  title: "Checkout direction",
  mode: "html-prototype" as const,
  format: "html" as const,
  path: "/tmp/design/checkout.html",
  relativePath: ".autopilot/design/checkout.html",
  body: "<main>checkout</main>",
  mock: {
    path: "/tmp/design/checkout-mock.html",
    relativePath: ".autopilot/design/checkout-mock.html",
    body: "<main>mock</main>",
  },
};

async function fixture(t: test.TestContext) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug, configuration) values
      ('p1','One','one', '{"playbook":{"run":"pnpm dev","test":"pnpm test","rules":"Keep it small.","recorded":{"test":{"by":"agent","runId":"run_0","at":"2026-01-01T00:00:00.000Z","note":"from the previous run"}}}}'::jsonb);
    insert into repos (id, project_id, name, mirror_path, remote_url, provider)
      values ('repo_1','p1','app','/tmp/app.git','https://github.com/acme/app.git','github');
    insert into project_tasks (id, project_id, title, objective, status, sort_order)
      values ('ptask_1','p1','Fix checkout','Users cannot pay.','planned',0);
    insert into workstreams (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch)
      values ('ws_1','p1','ptask_1','repo_1','Fix checkout','Fix checkout','running','agent/fix','main');
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
      values ('task_1','ws_1','Fix checkout','brief','low','queued',false);
    insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, profile_id, runtime_id)
      values ('run_1','task_1','ws_1',1,'queued','claude', 'opus', 'prof_1', 'rt_1');
    insert into harness_profiles (id, harness_id, name) values ('prof_1','claude','Work account');
    insert into runtimes (id, name, token, approval_state) values ('rt_1','This Mac','tok','approved');
    insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, revoked_at)
      values ('ag_1','p1','Acme production','acme-production','cloud project','agent-acme','ready',null),
             ('ag_2','p1','Old staging','old-staging','cloud project','agent-staging','revoked', now());
    -- The booted schema already has the built-in library and its engineering grants.
    update tool_grants set revoked_at = now()
      where scope_kind = 'role' and scope_id = 'engineering'
        and tool_id = (select id from tool_definitions where key = 'discovery.record');
  `);
  return db;
}

function input(overrides: Partial<CaptureRunContextInput> = {}): CaptureRunContextInput {
  return {
    runId: "run_1",
    projectId: "p1",
    configuration: {
      playbook: {
        run: "pnpm dev",
        test: "pnpm test",
        rules: "Keep it small.",
        recorded: {
          test: { by: "agent", runId: "run_0", at: "2026-01-01T00:00:00.000Z", note: "from the previous run" },
        },
      },
    },
    task: {
      title: "Fix checkout",
      objective: "Fix checkout\n\nProject playbook (how to work in this project; follow its rules):\n### Run the application\npnpm dev",
      risk: "low",
      design,
    },
    promptParts: ["rules.worktree", "design.handoff", "tool.pr", "tool.image", "tool.memory"],
    tools: {
      grants: [
        { id: "pr.open", url: "https://api.example/api/agent/tools/open-change", version: 1 },
        { id: "image.add", url: "https://api.example/api/agent/tools/attach-image", version: 1 },
        { id: "playbook.record", url: "https://api.example/api/agent/tools/playbook", version: 1 },
      ],
      effective: [
        { toolId: "td_pr", key: "pr.open", name: "Open pull request", description: "", permission: "change_request:write", secretRef: null, handler: "pr.open", version: 1, scopeKind: "role", scopeId: "engineering", grantId: "tg_pr" },
        { toolId: "td_image", key: "image.add", name: "Publish image", description: "", permission: "run:write", secretRef: null, handler: "image.add", version: 1, scopeKind: "role", scopeId: "engineering", grantId: "tg_image" },
        { toolId: "td_memory", key: "memory.propose", name: "Propose memory", description: "", permission: "memory:write", secretRef: null, handler: "memory.propose", version: 1, scopeKind: "role", scopeId: "engineering", grantId: "tg_memory" },
        { toolId: "td_playbook", key: "playbook.record", name: "Record playbook entry", description: "", permission: "project:write", secretRef: null, handler: "playbook.record", version: 1, scopeKind: "role", scopeId: "engineering", grantId: "tg_playbook" },
      ],
      instructions: ["Plugin rule one."],
    },
    attachments: [
      { id: "att_read", name: "before.png", mimeType: "image/png", size: 3, readable: true, reason: null },
      { id: "att_missing", name: "lost.png", mimeType: "image/png", size: 3, readable: false, reason: "The stored bytes could not be read when this run started." },
    ],
    design,
    adapter: "claude",
    model: "opus",
    profileId: "prof_1",
    runtimeId: "rt_1",
    resumeSession: true,
    conflictFix: false,
    billing: { mode: "credits", label: "API credits", source: "profile", accountId: null },
    credential,
    broker: null,
    repository: {
      repo: { id: "repo_1", name: "app", remote_url: "https://github.com/acme/app.git", provider: "github" },
      providerId: "github",
      providerLabel: "GitHub",
      branch: "agent/fix",
      baseBranch: "main",
      baseSha: "abc123",
      mode: "git",
      push: true,
      openChangeRequest: true,
      forgeCredential: true,
    },
    ...overrides,
  };
}

test("the snapshot records the prompt, instructions, design, tools, credentials and reach without a secret value", async (t) => {
  const db = await fixture(t);
  await db.rows(`insert into tool_approval_rules (project_id, rule) values ('p1', 'bash:docker compose')`);
  await captureRunContextSnapshot(db, input());

  const read = await workstreamTaskSnapshot(db, "ws_1");
  assert.equal(read.contextState, "captured");
  const context = read.context!;
  assert.equal(context.prompt.title, "Fix checkout");
  assert.match(context.prompt.objective, /pnpm dev/);
  assert.deepEqual(context.prompt.parts, ["rules.worktree", "design.handoff", "tool.pr", "tool.image", "tool.memory"]);
  assert.deepEqual(context.prompt.pluginInstructions, ["Plugin rule one."]);
  assert.equal(context.projectInstructions.entries.find((entry) => entry.key === "test")?.note, "from the previous run");
  assert.deepEqual(context.projectInstructions.missing, ["Take a screenshot"]);
  assert.equal(context.harness.profileName, "Work account");
  assert.equal(context.harness.runtimeName, "This Mac");
  assert.equal(context.harness.resumeSession, true);
  assert.equal(context.design?.title, "Checkout direction");
  assert.equal(context.design?.body, "<main>checkout</main>");
  assert.equal(context.design?.asset?.body, "<main>mock</main>");
  assert.deepEqual(
    context.attachments.map((attachment) => [attachment.id, attachment.readable]),
    [["att_read", true], ["att_missing", false]],
  );
  assert.deepEqual(
    context.tools.granted.map((tool) => tool.id),
    ["pr.open", "image.add", "playbook.record"],
  );
  assert.ok(context.tools.withheld.some((tool) => tool.id === "memory.propose" && /no endpoint/i.test(tool.reason)));
  assert.ok(context.tools.withheld.some((tool) => tool.id === "discovery.record" && /revoked/i.test(tool.reason)));
  // What the run could do without asking: the operator's `run` command and the
  // project's always-allow rule; the agent-recorded `test` entry grants nothing.
  assert.equal(context.tools.approvals?.autoApprove, false);
  assert.deepEqual(
    context.tools.approvals?.rules.filter((entry) => entry.source !== "default"),
    [
      { rule: "bash:pnpm dev", source: "playbook" },
      { rule: "bash:docker compose", source: "project" },
    ],
  );
  assert.equal(context.credentials.billing?.label, "API credits");
  assert.equal(context.credentials.harness?.present, true);
  assert.equal(context.credentials.harness?.kind, "api-key");
  assert.equal(context.credentials.access.length, 2);
  assert.equal(context.credentials.access.find((grant) => grant.id === "ag_2")?.state, "revoked");
  assert.equal(context.repository.providerLabel, "GitHub");
  assert.equal(context.repository.push, true);
  assert.equal(context.repository.forgeCredential, true);

  const stored = JSON.stringify(context);
  assert.doesNotMatch(stored, /c2VjcmV0|c2VjcmV0/);
  assert.doesNotMatch(stored, /Bearer|mintPath|token/);
});

test("a re-lease keeps the first context, and later project settings do not rewrite it", async (t) => {
  const db = await fixture(t);
  await captureRunContextSnapshot(db, input());
  await db.rows(`update projects set configuration = '{"playbook":{"run":"changed"}}'::jsonb where id = 'p1'`);
  await db.rows(`update tool_grants set revoked_at = now() where id = 'tg_pr'`);
  await captureRunContextSnapshot(db, input({ task: { ...input().task, objective: "rewritten" } }));

  const context = (await workstreamTaskSnapshot(db, "ws_1")).context!;
  assert.match(context.prompt.objective, /pnpm dev/);
  assert.equal(context.projectInstructions.entries.find((entry) => entry.key === "run")?.value, "pnpm dev");
  assert.ok(context.tools.granted.some((tool) => tool.id === "pr.open"));
});

test("a run without capture is missing, a queued run is pending, and no run is none", async (t) => {
  const db = await fixture(t);
  const queued = await workstreamTaskSnapshot(db, "ws_1");
  assert.equal(queued.contextState, "pending");
  assert.equal(queued.context, null);

  await db.rows(`update runs set status = 'completed', finished_at = now() where id = 'run_1'`);
  const old = await workstreamTaskSnapshot(db, "ws_1");
  assert.equal(old.contextState, "missing");
  assert.equal(old.context, null);

  await db.exec(`
    insert into workstreams (id, project_id, title, objective, status, branch, base_branch)
      values ('ws_none','p1','No run','No run','queued','agent/none','main');
  `);
  const none = await workstreamTaskSnapshot(db, "ws_none");
  assert.equal(none.contextState, "none");
  assert.equal(none.runId, null);
});
