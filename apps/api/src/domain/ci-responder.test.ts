import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import test from "node:test";
import {
  DEFAULT_PROJECT_WORKFLOW,
  PluginManifest,
  ProjectWorkflowSchema,
  WORKFLOW_EVENT_TYPES,
  builtinNodeContainers,
  containerFromContribution,
  containersInEffect,
  routeWorkflowEvent,
  type CommandInput,
} from "@autopilot/contracts";
import { readFileSync } from "node:fs";
import type { Db } from "../db";
import type { CommandResult } from "./commands";
import { ciObserver, setBranchCiFailedListener } from "./ci-observation";
import type { EventStore } from "./store";
import { registerWorkflowHandler } from "./workflow-hooks";
import {
  CI_AGENT,
  CI_CAPABILITY,
  CI_POLL_MS,
  CI_RESPONDER_ACTOR,
  ciPollIntervalMs,
  CiResponder,
  acceptHook,
  combineSignals,
  decide,
  engineeringDispatch,
  fixBrief,
  ciStatusPayload,
  handleTicketReady,
  pollLinkedDefaultBranches,
  setCiResponderCommands,
  signalFromStatusPayload,
  ticketReadyPayload,
  watchedRepositories,
  logsFromDetail,
  parseHook,
  signalFromScope,
  verifyHookSignature,
  CI_ATTEMPTS_OPTION,
  CI_FAILED_EVENT,
  ciFailedSource,
  CI_MAIN_TRIGGER,
  ENGINEERING_AGENT,
  attributionFrom,
  branchFixMessage,
  decideBranch,
  findMergeCulprit,
  handleBranchFailed,
  mainCiNode,
  publishCiStatus,
  respondToBranchFailure,
  type BranchFailure,
  type BranchPorts,
  type CiAttribution,
  type MergeCulprit,
  type CiSignal,
  type CiTarget,
  type FailingRun,
  type OpenedWork,
  type WorkstreamSnap,
} from "./ci-responder";

const SECRET = "test-hook-secret";

function run(id: string, log: string | null = null): FailingRun {
  return { id, name: "CI", conclusion: "failure", url: `https://ci.example/runs/${id}`, log };
}

function failed(sha: string, id = "1"): CiSignal {
  return { status: "failed", sha, runs: [run(id)] };
}

function memory() {
  const rows = new Map<string, unknown>();
  return {
    async get(collection: string, key: string) {
      return rows.get(`${collection}:${key}`) ?? null;
    },
    async put(collection: string, key: string, value: unknown) {
      rows.set(`${collection}:${key}`, value);
    },
  };
}

function target(): CiTarget {
  return {
    key: "proj_1:repo_1",
    projectId: "proj_1",
    repositoryId: "repo_1",
    repositoryName: "app",
    slug: "acme/app",
    branch: "main",
  };
}

const CULPRIT: MergeCulprit = {
  workstreamId: "ws_merged",
  taskId: "task_merged",
  title: "Add billing export",
  prUrl: "https://github.com/acme/app/pull/42",
  prNumber: 42,
};

function harness(initial: CiSignal | null, options: { culprit?: MergeCulprit | null; attribution?: CiAttribution } = {}) {
  const opened: Array<{ title: string; objective: string }> = [];
  const closed: Array<{ taskId: string; taskStatus: string }> = [];
  const recorded: Array<{ title: string }> = [];
  const logs: string[] = [];
  let read = initial;
  let workstream: WorkstreamSnap | null = null;
  let openResult: OpenedWork = { taskId: "task_1", workstreamId: "ws_1", state: "started", message: "started" };
  let culprit = options.culprit === undefined ? CULPRIT : options.culprit;
  const responder = new CiResponder({
    targets: async () => [{ ...target(), ...(options.attribution ? { attribution: options.attribution } : {}) }],
    read: async () => read,
    logs: async (_target, runs) => runs,
    workstream: async () => workstream,
    culprit: async () => culprit,
    open: async (work) => {
      opened.push(work);
      return openResult;
    },
    record: async (work) => {
      recorded.push(work);
      return { taskId: "task_needs_you" };
    },
    close: async (work) => {
      closed.push(work);
    },
    storage: memory(),
    log: (message) => logs.push(message),
  });
  return {
    responder,
    opened,
    closed,
    recorded,
    logs,
    setRead(signal: CiSignal | null) {
      read = signal;
    },
    setWorkstream(next: WorkstreamSnap | null) {
      workstream = next;
    },
    setOpen(next: OpenedWork) {
      openResult = next;
    },
    setCulprit(next: MergeCulprit | null) {
      culprit = next;
    },
  };
}

test("a red default branch starts one fix and a second failing run does not", async () => {
  const fix = harness(failed("abc123def456", "10"));
  await fix.responder.tick();
  fix.setRead(failed("abc123def456", "11"));
  await fix.responder.tick();
  assert.equal(fix.opened.length, 1);
  assert.match(fix.opened[0]!.objective, /abc123def456/);
  assert.match(fix.opened[0]!.objective, /pull request against the default branch/);
  assert.equal(fix.closed.length, 0);
});

test("a hook for another failing run on the same main does not start a second engineer", async () => {
  const fix = harness(null);
  const notice = { kind: "failure" as const, slug: "acme/app", branch: "main", sha: "abc123def456", run: run("10") };
  await fix.responder.onHook(notice);
  await fix.responder.onHook({ ...notice, run: run("11") });
  assert.equal(fix.opened.length, 1);
});

test("a green default branch closes the in-flight fix and a later breakage can start again", async () => {
  const fix = harness(failed("abc123def456"));
  await fix.responder.tick();
  fix.setWorkstream({ status: "running", archived: false });
  fix.setRead({ status: "passed", sha: "abc123def456", runs: [] });
  await fix.responder.tick();
  assert.equal(fix.closed.length, 1);
  assert.equal(fix.closed[0]!.taskStatus, "done");
  fix.setRead(failed("fff999aaa111", "30"));
  await fix.responder.tick();
  assert.equal(fix.opened.length, 2);
});

test("a fix that finishes while main is still red is escalated instead of restarted", async () => {
  const fix = harness(failed("abc123def456"));
  await fix.responder.tick();
  fix.setWorkstream({ status: "failed", archived: false });
  fix.setRead(failed("abc123def456", "12"));
  await fix.responder.tick();
  assert.equal(fix.opened.length, 1);
  assert.equal(fix.recorded.length, 1);
  assert.match(fix.recorded[0]!.title, /Needs you/);
  await fix.responder.tick();
  assert.equal(fix.recorded.length, 1);
});

test("a fix that is ready for review stays the one in flight", async () => {
  const fix = harness(failed("abc123def456"));
  await fix.responder.tick();
  fix.setWorkstream({ status: "ready_for_review", archived: false });
  fix.setRead(failed("abc123def456", "12"));
  await fix.responder.tick();
  assert.equal(fix.opened.length, 1);
  assert.equal(fix.recorded.length, 0);
});

test("a red reading with no commit does not start an engineer", async () => {
  const fix = harness({ status: "failed", sha: "  ", runs: [] });
  await fix.responder.tick();
  assert.equal(fix.opened.length, 0);
  assert.ok(fix.logs.some((line) => line.includes("no commit")));
});

test("a refused start is cancelled and retried on the next reading", async () => {
  const fix = harness(failed("abc123def456"));
  fix.setOpen({ taskId: "task_stuck", workstreamId: null, state: "refused", message: "Every agent slot is in use." });
  await fix.responder.tick();
  assert.equal(fix.closed.length, 1);
  assert.equal(fix.closed[0]!.taskStatus, "cancelled");
  fix.setOpen({ taskId: "task_1", workstreamId: "ws_1", state: "started", message: "started" });
  await fix.responder.tick();
  assert.equal(fix.opened.length, 2);
});

test("a feature-branch failure is not a default-branch fix", async () => {
  const fix = harness(null);
  await fix.responder.onHook({ kind: "failure", slug: "acme/app", branch: "feature", sha: "abc123def456", run: run("9") });
  assert.equal(fix.opened.length, 0);
});

test("decisions", () => {
  const watch = { attempts: 0, flight: null, escalationTaskId: null };
  assert.equal(decide(failed("abc"), watch).action, "dispatch");
  assert.equal(decide({ status: "passed", sha: "abc", runs: [] }, watch).action, "ignore");
  assert.equal(decide({ status: "failed", sha: "", runs: [] }, watch).action, "report");
  const open = {
    attempts: 1,
    flight: { taskId: "t", workstreamId: "w", sha: "abc", phase: "open" as const },
    escalationTaskId: null,
  };
  assert.equal(decide(failed("def", "2"), open).action, "dedupe");
  assert.equal(decide({ status: "passed", sha: "abc", runs: [] }, open).action, "close");
  const ended = { ...open, flight: { ...open.flight, phase: "ended" as const } };
  assert.equal(decide(failed("abc"), ended).action, "escalate");
  assert.equal(combineSignals(failed("old"), { status: "passed", sha: "new", runs: [] })?.status, "passed");
  assert.equal(combineSignals(failed("same"), { status: "running", sha: "same", runs: [] })?.status, "failed");
});

test("webhook bodies become default-branch notices and a signature is required", async () => {
  const payload = {
    action: "completed",
    workflow_run: {
      id: 582,
      name: "CI",
      head_branch: "main",
      head_sha: "abc123def456",
      conclusion: "failure",
      html_url: "https://github.com/acme/app/actions/runs/582",
    },
    repository: { full_name: "acme/app", default_branch: "main" },
  };
  const body = Buffer.from(JSON.stringify(payload));
  const signature = `sha256=${createHmac("sha256", SECRET).update(body).digest("hex")}`;
  assert.equal(verifyHookSignature(body, { "x-hub-signature-256": signature }, SECRET), true);
  assert.equal(verifyHookSignature(body, { "x-hub-signature-256": signature }, "other-secret"), false);
  assert.equal(verifyHookSignature(body, { "x-gitlab-token": SECRET }, SECRET), true);

  const notices: string[] = [];
  const accepted = await acceptHook({
    secret: SECRET,
    headers: { "x-github-event": "workflow_run", "x-hub-signature-256": signature },
    body,
    onNotice: async (notice) => {
      notices.push(notice.kind);
    },
  });
  assert.equal(accepted.status, 204);
  assert.deepEqual(notices, ["failure"]);
  assert.equal((await acceptHook({ secret: null, headers: {}, body, onNotice: async () => undefined })).status, 503);
  assert.equal(
    (await acceptHook({ secret: SECRET, headers: { "x-hub-signature-256": "sha256=nope" }, body, onNotice: async () => undefined })).status,
    401,
  );

  const parsed = parseHook("workflow_run", payload);
  assert.equal(parsed.kind, "failure");
  if (parsed.kind === "failure") assert.equal(parsed.run.url, "https://github.com/acme/app/actions/runs/582");
  assert.equal(
    parseHook("check_suite", {
      action: "completed",
      check_suite: { id: 9, head_branch: "feature", head_sha: "abc", conclusion: "failure" },
      repository: { full_name: "acme/app", default_branch: "main" },
    }).kind,
    "ignore",
  );
  assert.equal(
    parseHook("Pipeline Hook", {
      object_attributes: { id: 3, ref: "main", sha: "abc123", status: "success" },
      project: { path_with_namespace: "acme/app", default_branch: "main" },
    }).kind,
    "recheck",
  );
  assert.equal(parseHook("ping", {}).kind, "ignore");
});

test("the brief keeps the failure and drops credentials", () => {
  const brief = fixBrief({
    repository: "app",
    branch: "main",
    sha: "abc123def456",
    runs: [run("10", "TOKEN=ghp_abcdefghijklmnopqrstuvwxyz123456\nexpected 1")],
  });
  assert.equal(brief.objective.includes("ghp_"), false);
  assert.match(brief.objective, /\[redacted\]/);
  assert.match(brief.objective, /expected 1/);
  assert.equal(
    logsFromDetail({
      run: {
        id: "10",
        name: "CI",
        number: 1,
        sha: "abc",
        status: "failed",
        conclusion: "failure",
        startedAt: null,
        durationSeconds: null,
        url: null,
        trigger: "branch",
      },
      jobs: [
        {
          id: "j",
          name: "test",
          status: "failed",
          conclusion: "failure",
          startedAt: null,
          completedAt: null,
          url: null,
          steps: [],
          log: "glpat-secretvalue123456",
          logState: "ok",
        },
      ],
    })?.includes("glpat-"),
    false,
  );
});

test("a head rollup becomes the signal the responder decides on", () => {
  assert.equal(
    signalFromScope({
      branch: "main",
      sha: "abc",
      status: "failed",
      checks: [
        { name: "CI", status: "failed", startedAt: null, durationSeconds: null, runId: "10", url: "https://ci.example/10" },
        { name: "lint", status: "passed", startedAt: null, durationSeconds: null, runId: "11", url: null },
      ],
    })
      ?.runs.map((item) => item.id)
      .join(),
    "10",
  );
  assert.equal(signalFromScope({ branch: "main", sha: "abc", status: "skipped", checks: [] }), null);
});

test("dispatch creates a ticket and starts it, and close stops the run", async () => {
  const commands: CommandInput[] = [];
  const actors: string[] = [];
  const sql: string[] = [];
  const port = engineeringDispatch(
    {
      async rows(query: string) {
        sql.push(query);
        return query.includes("from runs") ? [{ id: "run_1" }] : [];
      },
      async one(): Promise<Record<string, unknown> | null> {
        return { status: "running", archived: false };
      },
    },
    {
      async execute(input, actorId) {
        commands.push(input);
        if (actorId) actors.push(actorId);
        return { ok: true, result: { taskId: "task_1" } };
      },
      async startProjectTask() {
        return {
          ok: true,
          result: {
            taskId: "task_1",
            workstreamId: "ws_1",
            startState: "approval",
            approvalId: "apv_1",
            startMessage: "Approval requested.",
          },
        };
      },
    },
  );
  const opened = await port.open({ projectId: "proj_1", repoId: "repo_1", title: "Fix main CI", objective: "The branch is red." });
  assert.equal(opened.state, "started");
  assert.equal(opened.workstreamId, "ws_1");
  assert.equal(commands[0]?.type, "projectTask.create");
  const release = commands.find((command) => command.type === "approval.resolve");
  assert.ok(release);
  if (release?.type === "approval.resolve") {
    assert.equal(release.payload.approvalId, "apv_1");
    assert.equal(release.payload.decision, "approved");
  }

  commands.length = 0;
  await port.close({ taskId: "task_1", workstreamId: "ws_1", taskStatus: "done", reason: "The default branch main is green again." });
  assert.ok(sql.some((query) => query.includes("update approvals")));
  assert.deepEqual(
    commands.map((command) => command.type),
    ["run.cancel", "workstream.archive", "projectTask.update"],
  );
  assert.ok(actors.every((actor) => actor === CI_RESPONDER_ACTOR));
});

test("a red default-branch workflow_run hook is a failure notice for that commit", () => {
  const notice = parseHook("workflow_run", {
    action: "completed",
    workflow_run: {
      id: 1,
      name: "CI",
      head_branch: "main",
      head_sha: "abc123def456",
      conclusion: "failure",
      event: "push",
      html_url: "https://github.com/acme/app/actions/runs/1",
    },
    repository: { full_name: "acme/app", default_branch: "main" },
  });
  assert.equal(notice.kind, "failure");
  if (notice.kind !== "failure") return;
  assert.equal(decide({ status: "failed", sha: notice.sha, runs: [notice.run] }, { attempts: 0, flight: null, escalationTaskId: null }).action, "dispatch");
});

test("a fix starts as already routed, so a Planning → Discovery link does not take it", async () => {
  const starts: Array<Record<string, unknown> | undefined> = [];
  const port = engineeringDispatch(
    { rows: async () => [], one: async () => null },
    {
      async execute(): Promise<CommandResult> {
        return { ok: true, result: { taskId: "task_1" } };
      },
      async startProjectTask(_taskId, _actorId, _trigger, overrides) {
        starts.push(overrides);
        return { ok: true, result: { taskId: "task_1", workstreamId: "ws_1", startState: "started" } };
      },
    },
  );
  await port.open({ projectId: "proj_1", repoId: "repo_1", title: "Fix", objective: "Red." });
  assert.deepEqual(starts, [{ repoId: "repo_1", objective: "Red.", fromWorkflow: true }]);
});

test("a parked start is refused when its approval cannot be released", async () => {
  const port = engineeringDispatch(
    { rows: async () => [], one: async () => null },
    {
      async execute(input): Promise<CommandResult> {
        if (input.type === "approval.resolve") return { ok: false, error: "Approval already resolved" };
        return { ok: true, result: { taskId: "task_1" } };
      },
      async startProjectTask() {
        return { ok: true, result: { taskId: "task_1", workstreamId: "ws_1", startState: "approval", approvalId: "apv_1" } };
      },
    },
  );
  const opened = await port.open({ projectId: "proj_1", repoId: "repo_1", title: "Fix", objective: "Red." });
  assert.equal(opened.state, "refused");
  assert.match(opened.message, /Approval already resolved/);
});

test("a failed create does not start an engineer", async () => {
  const port = engineeringDispatch(
    { rows: async () => [], one: async () => null },
    {
      async execute(): Promise<CommandResult> {
        return { ok: false, error: "Unknown project" };
      },
      async startProjectTask() {
        throw new Error("should not start");
      },
    },
  );
  const opened = await port.open({ projectId: "missing", repoId: "repo_1", title: "Fix", objective: "Red." });
  assert.equal(opened.state, "refused");
  assert.equal(opened.taskId, null);
});

test("the backup poll defaults to 15 minutes and can be turned down or off", () => {
  assert.equal(CI_POLL_MS, 15 * 60 * 1000);
  assert.equal(ciPollIntervalMs({}), CI_POLL_MS);
  assert.equal(ciPollIntervalMs({ CI_RESPONDER_POLL_MS: "60000" }), 60_000);
  assert.equal(ciPollIntervalMs({ CI_RESPONDER_POLL_MS: "0" }), 0);
  assert.equal(ciPollIntervalMs({ CI_RESPONDER_POLL_MS: "nope" }), CI_POLL_MS);
});

function ciManifest() {
  return PluginManifest.parse(JSON.parse(readFileSync(new URL("../../../../plugins/ci-responder/plugin.json", import.meta.url), "utf8")));
}

function ciContainer(id: string) {
  const manifest = ciManifest();
  const contribution = manifest.contributes.find((entry) => (entry as { id?: string }).id === id);
  return containerFromContribution(manifest.id, contribution as Record<string, unknown>);
}

test("ticket.ready from a red default branch starts an engineer immediately", async () => {
  const commands: CommandInput[] = [];
  setCiResponderCommands({
    async execute(input) {
      commands.push(input);
      return { ok: true, result: { taskId: "task_1" } };
    },
    async startProjectTask() {
      return { ok: true, result: { taskId: "task_1", workstreamId: "ws_1", startState: "approval", approvalId: "apv_1" } };
    },
  });
  const payload = ticketReadyPayload({ projectId: "proj_1", repoId: "repo_1", title: "Fix main CI", objective: "Red at abc." });
  assert.equal(payload.start, "immediate");
  assert.equal("merge" in payload, false);
  const opened = await handleTicketReady({
    db: { async rows() { return []; }, async one() { return null; } },
    payload,
  });
  assert.equal(opened?.state, "started");
  assert.equal(commands.some((command) => command.type === "approval.resolve"), true);
  assert.equal(await handleTicketReady({ db: { async rows() { return []; }, async one() { return null; } }, payload: { title: "Later" } }), null);
});

/** Webhook and poll both deliver `ci.status_changed` into the same watch. */
function statusLane(initial: CiSignal) {
  const store = memory();
  const opened: string[] = [];
  const archived: string[] = [];
  let reading = initial;
  let workstream: WorkstreamSnap | null = null;
  const linked = { ...target(), nodeId: "ci-fix" };
  const lane = new CiResponder({
    targets: async () => [linked],
    read: async () => reading,
    logs: async (_target, runs) => runs,
    workstream: async () => workstream,
    culprit: async () => CULPRIT,
    open: async () => {
      opened.push("start");
      return { taskId: "task_1", workstreamId: "ws_1", state: "started", message: "started" };
    },
    record: async () => ({ taskId: "task_needs_you" }),
    close: async (work) => {
      const commands: string[] = [];
      await engineeringDispatch(
        {
          async rows(query: string) {
            return query.includes("from runs") ? [{ id: "run_1" }] : [];
          },
          async one() {
            return { status: "running", archived: false };
          },
        },
        {
          async execute(input) {
            commands.push(input.type);
            return { ok: true, result: {} };
          },
          async startProjectTask() {
            return { ok: true, result: {} };
          },
        },
      ).close(work);
      if (commands.includes("workstream.archive")) archived.push(work.workstreamId ?? "");
    },
    storage: store,
    log: () => undefined,
  });
  const deliver = async (linkedTarget: CiTarget, signal: CiSignal) => {
    const payload = ciStatusPayload(linkedTarget, signal);
    await lane.receive(linkedTarget, signalFromStatusPayload(payload));
  };
  return {
    linked,
    opened,
    archived,
    deliver,
    setReading(signal: CiSignal) {
      reading = signal;
    },
    setWorkstream(next: WorkstreamSnap | null) {
      workstream = next;
    },
    poll: (enabled = true) =>
      pollLinkedDefaultBranches({
        enabled,
        targets: [linked],
        read: async () => reading,
        publish: deliver,
        readings: store,
      }),
  };
}

test("a backup poll starts one engineer when no webhook arrived", async () => {
  const lane = statusLane(failed("abc123def456"));
  const published = await lane.poll();
  assert.equal(published, 1);
  assert.deepEqual(lane.opened, ["start"]);
  assert.equal(await lane.poll(), 0, "the same red rollup is not published again");
  assert.deepEqual(lane.opened, ["start"]);
});

test("a backup poll after the webhook does not start a second engineer", async () => {
  const lane = statusLane(failed("abc123def456"));
  await lane.deliver(lane.linked, failed("abc123def456"));
  assert.deepEqual(lane.opened, ["start"]);
  const published = await lane.poll();
  assert.equal(published, 1, "the poll still reports the red head the webhook already handled");
  assert.deepEqual(lane.opened, ["start"]);
});

test("a green backup poll archives the in-flight fix", async () => {
  const lane = statusLane(failed("abc123def456"));
  await lane.poll();
  lane.setWorkstream({ status: "running", archived: false });
  lane.setReading({ status: "passed", sha: "abc123def456", runs: [] });
  const published = await lane.poll();
  assert.equal(published, 1);
  assert.deepEqual(lane.archived, ["ws_1"]);
});

test("the backup poll skips a project that has not opted in", async () => {
  const workflow = {
    version: 1,
    name: "Mine",
    nodes: [
      {
        id: "eng",
        title: "Engineering",
        plugin: "autopilot.engineering",
        view: "autopilot.engineering/view",
        agent: "autopilot.engineering/agent",
        order: 0,
        lead: true,
      },
    ],
    links: [],
  };
  const opted = {
    ...workflow,
    nodes: [
      ...workflow.nodes,
      {
        id: "ci-fix",
        title: "CI fix",
        plugin: "autopilot.ci-responder",
        view: "autopilot.ci-responder/fix",
        agent: CI_AGENT,
        order: 1,
        lead: false,
      },
    ],
  };
  const db = {
    async rows(sql: string, params?: unknown[]) {
      if (sql.includes("from projects")) {
        return [
          { id: "plain", name: "Plain", configuration: { workflow } },
          { id: "opted", name: "Opted", configuration: { workflow: opted } },
          { id: "unset", name: "Unset", configuration: {} },
        ];
      }
      const projectId = params?.[0];
      if (projectId === "opted") {
        return [{ id: "repo_1", name: "app", remote_url: "https://github.com/acme/app.git", default_branch: "main" }];
      }
      return [{ id: "repo_other", name: "other", remote_url: "https://github.com/acme/other.git", default_branch: "main" }];
    },
    async one() {
      return null;
    },
  } as Pick<Db, "rows" | "one"> as Db;
  const watched = await watchedRepositories(db);
  assert.deepEqual(
    watched.map((item) => item.projectId),
    ["opted"],
  );
  let reads = 0;
  const published = await pollLinkedDefaultBranches({
    enabled: true,
    targets: watched,
    read: async () => {
      reads += 1;
      return failed("abc123def456");
    },
    publish: async () => undefined,
    readings: memory(),
  });
  assert.equal(reads, 1);
  assert.equal(published, 1);
  assert.equal(
    await pollLinkedDefaultBranches({
      enabled: false,
      targets: watched,
      read: async () => {
        reads += 1;
        return failed("abc123def456");
      },
      publish: async () => undefined,
      readings: memory(),
    }),
    0,
  );
  assert.equal(reads, 1);
});

/* ── CI in the workflow: both go through Engineering ──────────────────── */

function ciWorkflow(extra: { nodes?: Record<string, unknown>[]; links?: Record<string, unknown>[] } = {}) {
  return {
    version: 1,
    name: "With CI",
    entry: "planning",
    nodes: [
      { id: "planning", title: "Planning", plugin: "autopilot.planning", agent: "autopilot.planning/pm", order: 0, lead: true },
      { id: "engineering", title: "Engineering", plugin: "autopilot.engineering", agent: ENGINEERING_AGENT, order: 1, lead: false, config: { "ci-attempts": 3 } },
      ...(extra.nodes ?? []),
    ],
    links: [{ from: "planning", to: "engineering", trigger: "ticket.ready" }, ...(extra.links ?? [])],
  };
}

const MAIN_NODE = { id: "main", title: "Main branch CI", plugin: "autopilot.ci-responder", agent: CI_MAIN_TRIGGER, order: 2, lead: false, config: { attribution: "any" } };
const MAIN_LINK = { from: "main", to: "engineering", trigger: "ci.status_changed" };
/** Engineering's `ci.failed` looped back to itself: the engineer that owns the ticket works on it again. */
const CI_FAILED_LOOP = { from: "engineering", to: "engineering", trigger: CI_FAILED_EVENT };

function ciContainers() {
  const manifest = ciManifest();
  return containersInEffect([{ id: manifest.id, contributes: manifest.contributes as Record<string, unknown>[] }]);
}

test("the CI plugin contributes only the Main branch CI trigger; Engineering sends and accepts ci.failed", () => {
  const manifest = ciManifest();
  assert.deepEqual(manifest.contributes.map((entry) => (entry as { id: string }).id), ["main"], "no separate CI fix node is offered");
  const main = ciContainer("main");
  assert.equal(main?.id, CI_MAIN_TRIGGER);
  assert.deepEqual(main?.subscribes, []);
  assert.deepEqual(main?.emits, ["ci.status_changed"]);
  assert.equal(main?.options.find((option) => option.id === "attribution")?.default, "merge");
  const engineering = builtinNodeContainers().find((container) => container.id === ENGINEERING_AGENT);
  assert.ok(engineering?.subscribes.includes("ci.status_changed"));
  assert.ok(engineering?.subscribes.includes(CI_FAILED_EVENT));
  assert.ok(engineering?.emits.includes(CI_FAILED_EVENT));
  assert.equal(engineering?.options.find((option) => option.id === CI_ATTEMPTS_OPTION)?.default, 2);
  assert.ok(WORKFLOW_EVENT_TYPES.includes(CI_FAILED_EVENT as (typeof WORKFLOW_EVENT_TYPES)[number]));
});

test("a red main goes Main branch CI → Engineering, with the trigger's attribution", () => {
  const workflow = ProjectWorkflowSchema.parse(ciWorkflow({ nodes: [MAIN_NODE], links: [MAIN_LINK] }));
  const status = routeWorkflowEvent(workflow, { type: "ci.status_changed", sourceNodeId: "main" }, ciContainers());
  assert.deepEqual(status.map((delivery) => [delivery.from?.id, delivery.to.id, delivery.agent]), [["main", "engineering", ENGINEERING_AGENT]]);
  assert.equal(attributionFrom(status[0]!.from?.config, status[0]!.config), "any");
  assert.equal(attributionFrom(undefined, {}), "merge");
});

test("a red ticket branch is Engineering's ci.failed, looped back to Engineering", () => {
  const workflow = ProjectWorkflowSchema.parse(ciWorkflow({ links: [CI_FAILED_LOOP] }));
  assert.equal(ciFailedSource(workflow)?.id, "engineering");
  const deliveries = routeWorkflowEvent(workflow, { type: CI_FAILED_EVENT, sourceNodeId: "engineering" }, ciContainers());
  assert.deepEqual(deliveries.map((delivery) => [delivery.from?.id, delivery.to.id, delivery.capability]), [["engineering", "engineering", "engineering"]]);
  assert.equal(deliveries[0]!.config[CI_ATTEMPTS_OPTION], 3);
});

test("neither behaviour is on by default: only a saved workflow that draws it acts", () => {
  assert.equal(mainCiNode({}), null, "the default workflow lists no CI trigger");
  assert.equal(mainCiNode({ workflow: ciWorkflow() }), null);
  assert.deepEqual(mainCiNode({ workflow: ciWorkflow({ nodes: [MAIN_NODE], links: [MAIN_LINK] }) }), { nodeId: "main", trigger: true });
  const legacy = ciWorkflow({ nodes: [{ id: "fix", title: "CI fix", plugin: "autopilot.ci-responder", agent: CI_AGENT, order: 3, lead: false }] });
  assert.deepEqual(mainCiNode({ workflow: legacy }), { nodeId: "fix", trigger: false }, "a workflow saved with CI fix keeps it");
  assert.equal(ciFailedSource(DEFAULT_PROJECT_WORKFLOW), null, "the default workflow does not send ci.failed anywhere");
  assert.equal(ciFailedSource(ProjectWorkflowSchema.parse(ciWorkflow())), null);
});

test("Main branch CI is the source a status is published from, and Engineering receives it", async () => {
  const published: Array<Record<string, unknown>> = [];
  const db = {
    async one(sql: string) {
      if (sql.includes("from projects")) return { configuration: { workflow: ciWorkflow({ nodes: [MAIN_NODE], links: [MAIN_LINK] }) } };
      return null;
    },
    async rows() {
      return [];
    },
  } as unknown as Db;
  registerWorkflowHandler({
    agent: ENGINEERING_AGENT,
    capability: "engineering",
    event: "ci.status_changed",
    handle: async (ctx) => {
      published.push({ to: ctx.delivery.to.id, from: ctx.delivery.from?.id, sha: ctx.payload.sha });
    },
  });
  await publishCiStatus(db, { ...target(), sourceNodeId: "main" }, failed("abc123def456"));
  assert.deepEqual(published, [{ to: "engineering", from: "main", sha: "abc123def456" }]);
});

/* ── Attribution ───────────────────────────────────────────────────────── */

test("a merge that breaks main starts one fix whose brief names the failing checks and the culprit merge", async () => {
  const fix = harness(failed("abc123def456", "77"));
  await fix.responder.tick();
  assert.equal(fix.opened.length, 1);
  const brief = fix.opened[0]!.objective;
  assert.match(brief, /https:\/\/ci\.example\/runs\/77/);
  assert.match(brief, /Culprit: the merge of #42 "Add billing export" \(https:\/\/github\.com\/acme\/app\/pull\/42\) at `abc123def456`/);
  assert.match(brief, /ticket task_merged/);
});

test("a red main no merge explains is reported once, not guessed at, and green closes the report", async () => {
  const fix = harness(failed("abc123def456"), { culprit: null });
  await fix.responder.tick();
  await fix.responder.tick();
  assert.equal(fix.opened.length, 0, "no fixer is started for a breakage no merge explains");
  assert.equal(fix.recorded.length, 1);
  assert.match(fix.recorded[0]!.title, /Needs you: main CI is red with no merge to blame \(abc123d\)/);
  fix.setRead({ status: "passed", sha: "abc123def456", runs: [] });
  await fix.responder.tick();
  assert.deepEqual(fix.closed, [{ taskId: "task_needs_you", workstreamId: null, taskStatus: "done", reason: "The default branch main is green again." }]);
});

test("a Main branch CI trigger set to any red head starts a fix with no merge to attribute", async () => {
  const fix = harness(failed("abc123def456"), { culprit: null, attribution: "any" });
  await fix.responder.tick();
  assert.equal(fix.opened.length, 1);
  assert.equal(fix.recorded.length, 0);
  assert.doesNotMatch(fix.opened[0]!.objective, /Culprit/);
});

test("green merges never start a fix", async () => {
  const fix = harness({ status: "passed", sha: "abc123def456", runs: [] });
  await fix.responder.tick();
  assert.equal(fix.opened.length + fix.recorded.length + fix.closed.length, 0);
});

test("recovery: a fix that lands turns main green, closes the fix and lets a later breakage start again", async () => {
  const fix = harness(failed("abc123def456"));
  await fix.responder.tick();
  fix.setWorkstream({ status: "done", archived: false });
  fix.setRead({ status: "passed", sha: "f1x000000000", runs: [] });
  await fix.responder.tick();
  assert.equal(fix.closed[0]?.taskId, "task_1");
  assert.equal(fix.closed[0]?.taskStatus, "done");
  fix.setRead(failed("bbb222ccc333"));
  await fix.responder.tick();
  assert.equal(fix.opened.length, 2, "a new breakage is a new attempt, not an escalation");
});

test("the culprit is the workstream whose merged change request has the red commit as its merge", async () => {
  const seen: unknown[][] = [];
  const db = {
    async one(_sql: string, params: unknown[]) {
      seen.push(params);
      return params[1] === "abc123def456"
        ? { id: "ws_merged", project_task_id: "task_merged", title: "Add billing export", pr_url: "https://github.com/acme/app/pull/42", pr_number: 42 }
        : null;
    },
  } as unknown as Pick<Db, "one">;
  assert.deepEqual(await findMergeCulprit(db, "repo_1", "ABC123DEF456"), CULPRIT);
  assert.equal(await findMergeCulprit(db, "repo_1", "0000000"), null);
  assert.equal(await findMergeCulprit(db, "repo_1", "  "), null);
  assert.deepEqual(seen[0], ["repo_1", "abc123def456"]);
});

/* ── A ticket's branch ─────────────────────────────────────────────────── */

function branchLane(initial: CiSignal | null, options: { attempts?: number; delivered?: boolean } = {}) {
  const sent: Array<Record<string, unknown>> = [];
  const recorded: Array<{ title: string; objective: string }> = [];
  let reading = initial;
  const failure: BranchFailure = {
    projectId: "proj_1",
    workstreamId: "ws_ticket",
    repositoryId: "repo_1",
    branch: "agent/billing-export",
    title: "Add billing export",
    nodeId: "branch",
    attempts: options.attempts ?? 2,
  };
  const ports: BranchPorts = {
    read: async () => reading,
    logs: async (_failure, runs) => runs.map((item) => ({ ...item, log: "expected 2, got 3\nGITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123" })),
    send: async (_failure, payload) => {
      sent.push(payload);
      return options.delivered ?? true;
    },
    record: async (work) => {
      recorded.push(work);
      return { taskId: "task_branch_needs_you" };
    },
    storage: memory(),
    log: () => undefined,
  };
  return {
    sent,
    recorded,
    respond: () => respondToBranchFailure(ports, failure),
    setReading(signal: CiSignal | null) {
      reading = signal;
    },
  };
}

test("a red ticket branch goes back to its engineer once per failing commit", async () => {
  const lane = branchLane(failed("aaa111bbb222", "5"));
  assert.equal(await lane.respond(), "send");
  assert.equal(await lane.respond(), "dedupe", "the same red commit is not sent twice");
  assert.equal(lane.sent.length, 1);
  assert.deepEqual(
    { workstreamId: lane.sent[0]!.workstreamId, sha: lane.sent[0]!.sha, attempt: lane.sent[0]!.attempt, attempts: lane.sent[0]!.attempts },
    { workstreamId: "ws_ticket", sha: "aaa111bbb222", attempt: 1, attempts: 2 },
  );
});

test("a ticket branch that stays red is escalated after its attempts, once, instead of looping", async () => {
  const lane = branchLane(failed("sha_one_0001"), { attempts: 2 });
  await lane.respond();
  lane.setReading(failed("sha_two_0002"));
  assert.equal(await lane.respond(), "send");
  lane.setReading(failed("sha_three_03"));
  assert.equal(await lane.respond(), "escalate");
  lane.setReading(failed("sha_four_004"));
  assert.equal(await lane.respond(), "dedupe");
  assert.equal(lane.sent.length, 2);
  assert.equal(lane.recorded.length, 1);
  assert.match(lane.recorded[0]!.title, /Needs you: Add billing export CI is still red \(sha_thr\)/);
  assert.match(lane.recorded[0]!.objective, /after 2 automatic retries/);
});

test("a green or running ticket branch is left alone, and a red one no link carries is not counted", async () => {
  assert.equal(await branchLane({ status: "passed", sha: "abc", runs: [] }).respond(), "ignore");
  assert.equal(await branchLane({ status: "running", sha: "abc", runs: [] }).respond(), "ignore");
  const unlinked = branchLane(failed("abc123def456"), { delivered: false });
  assert.equal(await unlinked.respond(), "ignore");
  assert.equal(await unlinked.respond(), "ignore", "nothing was sent, so nothing is deduped either");
  assert.equal(unlinked.recorded.length, 0);
});

test("branch decisions", () => {
  const fresh = { sha: null, attempts: 0, escalationTaskId: null };
  assert.equal(decideBranch(failed("a"), fresh, 2), "send");
  assert.equal(decideBranch({ status: "failed", sha: "", runs: [] }, fresh, 2), "dedupe");
  assert.equal(decideBranch(failed("a"), { ...fresh, sha: "a", attempts: 1 }, 2), "dedupe");
  assert.equal(decideBranch(failed("b"), { ...fresh, sha: "a", attempts: 2 }, 2), "escalate");
  assert.equal(decideBranch(failed("c"), { sha: "b", attempts: 2, escalationTaskId: "t" }, 2), "dedupe");
  assert.equal(decideBranch(failed("a"), fresh, 0), "send", "at least one attempt");
  assert.equal(decideBranch(null, fresh, 2), "ignore");
});

test("the engineer is told in its own workstream, with the failing runs and no credentials", async () => {
  const commands: Array<{ input: CommandInput; actor: string | undefined }> = [];
  setCiResponderCommands({
    async execute(input, actor) {
      commands.push({ input, actor });
      return { ok: true, result: {} };
    },
    async startProjectTask() {
      throw new Error("a red ticket branch does not start a new ticket");
    },
  });
  const result = await handleBranchFailed({
    payload: {
      workstreamId: "ws_ticket",
      branch: "agent/billing-export",
      sha: "aaa111bbb222",
      runs: [{ ...run("5"), log: "expected 2, got 3\nGITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123" }],
      attempt: 1,
      attempts: 2,
    },
  });
  assert.deepEqual(result, { sent: true });
  assert.equal(commands.length, 1);
  assert.equal(commands[0]!.input.type, "workstream.message");
  assert.equal(commands[0]!.actor, CI_RESPONDER_ACTOR);
  const payload = commands[0]!.input.payload as { workstreamId: string; text: string };
  assert.equal(payload.workstreamId, "ws_ticket");
  assert.match(payload.text, /CI failed on this ticket's branch `agent\/billing-export` at `aaa111bbb222` \(automatic retry 1 of 2\)/);
  assert.match(payload.text, /https:\/\/ci\.example\/runs\/5/);
  assert.match(payload.text, /expected 2, got 3/);
  assert.match(payload.text, /Do not force-push/);
  assert.doesNotMatch(payload.text, /ghp_/);
  assert.deepEqual(await handleBranchFailed({ payload: {} }), { sent: false, error: "The failure names no workstream." });
  assert.equal(branchFixMessage({ branch: "b", sha: "", runs: [], attempt: 1, attempts: 1 }).includes("No individual failing run"), true);
});

test("a workstream's CI newly read as failed is handed to the branch listener; a repeat or a pass is not", async () => {
  const told: string[] = [];
  setBranchCiFailedListener(async (id) => {
    told.push(id);
  });
  let stored: unknown = null;
  const db = {
    async one() {
      return { ci_status: stored };
    },
    async rows() {
      return [];
    },
  } as unknown as Db;
  const events = {
    async append(_id: string, appended: Array<{ payload: unknown }>) {
      stored = appended[0]!.payload;
    },
  } as unknown as EventStore;
  const observe = ciObserver(db, events);
  const red = { state: "ok", status: "failed", conclusion: "failure", verifiedAt: null };
  await observe("ws_ticket", { state: "ok", status: "running", conclusion: null, verifiedAt: null });
  await observe("ws_ticket", red);
  await observe("ws_ticket", red);
  await observe("ws_ticket", { state: "ok", status: "passed", conclusion: "success", verifiedAt: null });
  await observe("ws_ticket", { state: "error", status: "failed", conclusion: null, verifiedAt: null });
  setBranchCiFailedListener(null);
  assert.deepEqual(told, ["ws_ticket"]);
});

test("a status delivered to Engineering opens one fix workstream itself, with the culprit in its brief", async () => {
  const { onCiStatus } = await import("../../../../plugins/ci-responder/server");
  const commands: CommandInput[] = [];
  let starts = 0;
  setCiResponderCommands({
    async execute(input) {
      commands.push(input);
      return { ok: true, result: { taskId: "task_fix" } };
    },
    async startProjectTask() {
      starts += 1;
      return { ok: true, result: { taskId: "task_fix", workstreamId: "ws_fix", startState: "started" } };
    },
  });
  const db = {
    async one(sql: string) {
      if (sql.includes("mergeCommitSha")) {
        return { id: "ws_merged", project_task_id: "task_merged", title: "Add billing export", pr_url: "https://github.com/acme/app/pull/42", pr_number: 42 };
      }
      return null;
    },
    async rows() {
      return [];
    },
  } as unknown as Db;
  const workflow = ProjectWorkflowSchema.parse(ciWorkflow({ nodes: [{ ...MAIN_NODE, config: {} }], links: [MAIN_LINK] }));
  const [delivery] = routeWorkflowEvent(workflow, { type: "ci.status_changed", sourceNodeId: "main" }, ciContainers());
  const payload = ciStatusPayload({ ...target(), key: "proj_direct:repo_1", projectId: "proj_direct" }, failed("abc123def456", "77"));
  const storage = { ...memory(), delete: async () => undefined, list: async () => [] } as unknown as Parameters<typeof onCiStatus>[1];
  await onCiStatus(db, storage, () => undefined, "proj_direct", payload, delivery);
  await onCiStatus(db, storage, () => undefined, "proj_direct", payload, delivery);
  assert.equal(starts, 1, "one breakage, one fix");
  const created = commands.find((command) => command.type === "projectTask.create")?.payload as { objective: string };
  assert.match(created.objective, /Culprit: the merge of #42/);
  assert.match(created.objective, /https:\/\/ci\.example\/runs\/77/);
});
