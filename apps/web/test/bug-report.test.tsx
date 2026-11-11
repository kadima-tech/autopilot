import assert from "node:assert/strict";
import test from "node:test";
import { bugReportContextSchema } from "@autopilot/contracts";
import { bugReportRoute, buildBugReportContext, type EnvironmentInfo } from "../src/lib/bugReport";
import { ClientErrorBuffer } from "../src/lib/clientErrors";
import type { UiState } from "../src/lib/store";

const environment: EnvironmentInfo = {
  userAgent: "Mozilla/5.0 Test",
  platform: "MacIntel",
  language: "en-GB",
  viewport: "1440x900",
  pixelRatio: 2,
  timeZone: "Europe/London",
  url: "http://127.0.0.1:5180/",
};

function state(overrides: Partial<UiState> = {}): UiState {
  return {
    ready: true,
    cursor: 0,
    projects: [{ id: "prj_1", name: "Notes API" }],
    workstreams: [{ id: "ws_1", projectId: "prj_1", title: "Fix pagination", status: "running", branch: "ap/fix" }],
    archived: [],
    archivedLoaded: true,
    projectTasks: [{ id: "pt_1", projectId: "prj_1", title: "Design the inbox", status: "in_progress" }],
    projectTasksLoaded: true,
    runtimes: [
      { id: "rt_1", name: "local", status: "online", activeRuns: 1, os: "darwin" },
      { id: "rt_2", name: "remote", status: "offline", activeRuns: 0, os: null },
    ],
    harnesses: [
      { id: "opencode", name: "OpenCode", installed: true, status: "ready", version: "1.2.3" },
      { id: "codex", name: "Codex", installed: false, status: "missing", version: null },
    ],
    providers: [],
    connection: "live",
    view: "workspace",
    selectedId: "ws_1",
    projectId: "all",
    uiStall: { ms: 1400, view: "board", at: 1 },
    ...overrides,
  } as unknown as UiState;
}

function build(s: UiState, errors = new ClientErrorBuffer().list()) {
  return buildBugReportContext({
    state: s,
    version: { sha: "ca51f63abc", branch: "main", startedAt: "2026-11-11T09:00:00.000Z" },
    shell: "tauri",
    desktopPlatform: "darwin",
    environment,
    errors,
    now: new Date("2026-11-11T10:00:00.000Z"),
  });
}

test("the engineering view reports the selected workstream and its project", () => {
  const context = build(state());

  assert.equal(context.view.name, "workspace");
  assert.equal(context.view.label, "Engineering");
  assert.equal(context.view.route, "engineering/workstream/ws_1");
  assert.deepEqual(context.selection.workstream, { id: "ws_1", title: "Fix pagination", status: "running", branch: "ap/fix" });
  assert.deepEqual(context.selection.project, { id: "prj_1", name: "Notes API" });
  assert.equal(context.selection.projectTask, null);
  assert.equal(context.app.commit, "ca51f63abc");
  assert.equal(context.runtime.runtimesOnline, 1);
  assert.deepEqual(context.runtime.harnesses.map((h) => h.id), ["opencode"], "uninstalled harnesses are noise");
  assert.deepEqual(context.runtime.uiStall, { ms: 1400, view: "board" });
  assert.equal(context.reportedAt, "2026-11-11T10:00:00.000Z");
});

test("a planning task page reports the task, not a stale workstream selection", () => {
  const context = build(state({ view: "board", projectTaskDetailId: "pt_1" }));

  assert.equal(context.view.route, "planning/task/pt_1");
  assert.equal(context.selection.workstream, null);
  assert.deepEqual(context.selection.projectTask, { id: "pt_1", title: "Design the inbox", status: "in_progress" });
  assert.deepEqual(context.selection.project, { id: "prj_1", name: "Notes API" });
});

test("routes cover every view", () => {
  assert.equal(bugReportRoute(state({ view: "workspace", selectedId: null })), "engineering");
  assert.equal(bugReportRoute(state({ view: "design", designTaskId: "pt_9" })), "design/task/pt_9");
  assert.equal(bugReportRoute(state({ view: "board", projectTaskDetailId: null, planningTab: "notes" })), "planning/notes");
  assert.equal(bugReportRoute(state({ view: "projects", projectDetailId: "prj_1", projectDetailTab: "integrations" })), "projects/prj_1/integrations");
  assert.equal(bugReportRoute(state({ view: "projects", projectDetailId: null })), "projects");
});

test("the context the dialog shows is exactly what the API accepts", () => {
  const errors = new ClientErrorBuffer();
  errors.record("error", [new Error("boom")]);
  const parsed = bugReportContextSchema.safeParse(build(state(), errors.list()));
  assert.ok(parsed.success, JSON.stringify(parsed.error?.issues));
});

test("the error buffer keeps only the newest entries and their stacks", () => {
  const buffer = new ClientErrorBuffer(3);
  for (let i = 0; i < 5; i += 1) buffer.record("console.error", [`message ${i}`, { i }]);
  const error = new Error("kaput");
  buffer.record("unhandledrejection", [error], new Date("2026-11-11T10:00:00.000Z"));

  const list = buffer.list();
  assert.equal(list.length, 3);
  assert.deepEqual(list.map((e) => e.message), ["message 3 {\"i\":3}", "message 4 {\"i\":4}", "Error: kaput"]);
  assert.equal(list[2]!.at, "2026-11-11T10:00:00.000Z");
  assert.match(list[2]!.stack ?? "", /kaput/);
});

test("huge error messages are clipped to what the API accepts", () => {
  const buffer = new ClientErrorBuffer();
  buffer.record("error", ["x".repeat(10_000)]);
  assert.ok(buffer.list()[0]!.message.length <= 2000);
});
