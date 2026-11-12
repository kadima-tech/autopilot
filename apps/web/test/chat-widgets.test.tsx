import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import {
  chatEntriesFromDesign,
  chatEntriesFromPlanning,
  chatEntriesFromWorkstreamEvents,
  type ChatEntry,
  type DesignReviewView,
  type NoteRefinementSession,
  type PlanningAction,
  type PlanningBreakout,
  type PlanningEvent,
  type StoredEvent,
  type WidgetKind,
} from "@autopilot/contracts";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { renderToStaticMarkup } = await import("react-dom/server");
const { INERT_WIDGET_CTX, defineWidget, renderWidget, widgetFor } = await import("../src/chat/widgets/registry");
const { WIDGET_SETS, designWidgets, engineeringWidgets, planningWidgets } = await import("../src/chat/widgets/sets");
const { FallbackWidget } = await import("../src/chat/widgets/FallbackWidget");
const { ApprovalCard } = await import("../src/chat/widgets/ApprovalCard");
type WidgetCtx = import("../src/chat/widgets/registry").WidgetCtx;
type WidgetTarget = import("../src/chat/widgets/registry").WidgetTarget;
type WidgetRegistry = import("../src/chat/widgets/registry").WidgetRegistry;

const at = "2026-11-11T10:00:00.000Z";
const widget = (type: WidgetKind, data: unknown, extra: Partial<ChatEntry> = {}): ChatEntry => ({
  key: `${type}-1`, seq: 1, turnId: null, createdAt: at, role: "system", kind: "widget", widget: { type, data }, ...extra,
});
const html = (entry: ChatEntry, registry: WidgetRegistry, ctx: WidgetCtx = INERT_WIDGET_CTX) =>
  renderToStaticMarkup(createElement("div", null, renderWidget(entry, registry, ctx)));

function recordingCtx(busy = false) {
  const decisions: Array<[string, string, string[] | undefined]> = [];
  const opened: WidgetTarget[] = [];
  const ctx: WidgetCtx = { busy, decide: (id, decision, ids) => decisions.push([id, decision, ids]), open: (target) => opened.push(target) };
  return { ctx, decisions, opened };
}

async function mount(entry: ChatEntry, registry: WidgetRegistry, ctx: WidgetCtx) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(createElement("div", null, renderWidget(entry, registry, ctx))));
  const click = async (label: string) => {
    const button = [...host.querySelectorAll("button")].find((node) => node.textContent?.includes(label));
    assert.ok(button, `button ${label}`);
    await act(async () => button.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true })));
  };
  return { host, click, unmount: () => act(async () => root.unmount()) };
}

test("the registry dispatches by widget kind and renders nothing for non-widget entries", () => {
  const seen: unknown[] = [];
  const registry: WidgetRegistry = {
    "diff": defineWidget(({ data }: { data: { label: string } }) => createElement("b", null, data.label), (data) => {
      seen.push(data);
      return data as { label: string };
    }),
  };
  assert.equal(html(widget("diff", { label: "custom" }), registry), "<div><b>custom</b></div>");
  assert.deepEqual(seen, [{ label: "custom" }]);
  assert.equal(html({ ...widget("diff", {}), kind: "text", text: "hi" }, registry), "<div></div>");
  assert.equal(widgetFor(registry, "image"), FallbackWidget);
});

test("unregistered kinds and unreadable data render the fallback line", () => {
  assert.equal(html(widget("design.brief", {}, { eventType: "custom.event" }), {}), '<div><div class="event-line"><span class="mono">custom.event</span></div></div>');
  assert.match(html(widget("planning.focus", { focus: "nope" }), planningWidgets), /<span class="mono">planning.focus<\/span>/);
  assert.match(html(widget("run.status", { status: "exploded", payload: {} }), engineeringWidgets), /<span class="mono">run.status<\/span>/);
  assert.match(html(widget("git.commit", {}), engineeringWidgets), /<span class="mono">git.commit<\/span>/);
});

test("every surface has its own widget set, and breakouts share planning's", () => {
  assert.equal(WIDGET_SETS.workstream, engineeringWidgets);
  assert.equal(WIDGET_SETS.planning, planningWidgets);
  assert.equal(WIDGET_SETS.breakout, planningWidgets);
  assert.equal(WIDGET_SETS.design, designWidgets);
});

test("engineering widgets render from projected workstream entries alone", () => {
  let seq = 0;
  const event = (type: string, payload: Record<string, unknown>): StoredEvent =>
    ({ seq: ++seq, workstreamId: "ws", runId: "run_1", type, payload, createdAt: at }) as StoredEvent;
  const image = { id: "att_1", name: "shot.png", mimeType: "image/png", size: 4, caption: "Home" };
  const entries = chatEntriesFromWorkstreamEvents([
    event("agent.image", { image }),
    event("run.completed", { summary: "Shipped it", diffstat: { files: 2, additions: 3, deletions: 1 } }),
    event("run.failed", { error: "Boom" }),
    event("run.stalled", { reason: "No heartbeat" }),
    event("run.cancelled", { reason: "User stop" }),
    event("approval.requested", { title: "Approve the plan" }),
    event("approval.resolved", { decision: "approved" }),
    event("change.opened", { url: "https://x/pr/1", provider: "github", number: 1, head: "feat", base: "main" }),
    event("change.ready", { url: "https://x/mr/2", provider: "gitlab", number: 2 }),
    event("change.failed", { automatic: true, error: "403" }),
    event("change.requested", { title: "Add widgets", draft: true }),
  ]).filter((entry) => entry.kind === "widget");
  const rendered = entries.map((entry) => html(entry, engineeringWidgets));
  const expected = [
    /class="event-image".*alt="Home"/,
    /Shipped it.*2 files, \+3 −1/,
    /color:var\(--red\)">Boom/,
    /Stalled: (?:<!-- -->)?No heartbeat/,
    /Cancelled (?:<!-- -->)?· User stop/,
    /color:var\(--amber\)">Approve the plan/,
    /Approval (?:<!-- -->)?approved/,
    /pull request(?:<!-- -->)? #(?:<!-- -->)?1.*feat(?:<!-- -->)? → (?:<!-- -->)?main/,
    /Marked.*merge request(?:<!-- -->)? #(?:<!-- -->)?2.*ready for review/,
    /Could not open the pull request(?:<!-- -->)?: (?:<!-- -->)?403/,
    /Pull request requested.*Add widgets.*· draft/,
  ];
  assert.equal(rendered.length, expected.length);
  rendered.forEach((markup, index) => assert.match(markup, expected[index]!, markup));

  const burst = chatEntriesFromWorkstreamEvents([
    event("tool.call", { name: "bash", ok: true, output: "a\nb" }),
    event("run.progress", { message: "Building", step: 1, total: 4 }),
    event("file.changed", { path: "src/a.ts", additions: 3, deletions: 1 }),
    event("git.commit", { sha: "abcdef123456", subject: "Fix" }),
    event("test.result", { name: "unit", status: "passed" }),
  ]);
  const folded = burst[0]!.activity!.entries.map((entry) => html(entry, engineeringWidgets)).join("\n");
  for (const pattern of [/tool-line.*bash.*2 lines/, /progress-line.*Building.*width:25%/, /mono">src\/a.ts.*\+(?:<!-- -->)?3/, /commit-line.*abcdef1.*Fix/, /test-line passed">unit/]) {
    assert.match(folded, pattern);
  }
  assert.match(html(widget("image", { image: null }), engineeringWidgets), /its reference is unreadable/);
  assert.match(html(widget("diff", { patch: "", files: 0, additions: 0, deletions: 0, commits: [], note: "clean" }), engineeringWidgets), /No changes on this branch yet\. \(clean\)/);
  assert.match(
    html(widget("diff", { patch: "diff --git a/x b/x\n@@ -1 +1 @@\n-a\n+b", files: 1, additions: 1, deletions: 1, commits: [] }), engineeringWidgets),
    /diff-file.*x<\/div>.*diff-line del.*-a.*diff-line add.*\+b/,
  );
});

test("a completed run that already answered shows only the completion line", () => {
  const entry = widget("run.status", { status: "completed", hasAnswer: true, payload: { summary: "Repeated answer" } });
  const markup = html(entry, engineeringWidgets);
  assert.match(markup, /Run completed/);
  assert.doesNotMatch(markup, /Repeated answer/);
});

test("the approval card resolves through ctx.decide", async () => {
  const { ctx, decisions } = recordingCtx();
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(createElement(ApprovalCard, { data: { approvalId: "ap_1", title: "Approve", detail: "Touches billing" }, ctx })));
  assert.match(host.innerHTML, /Approval required\.<\/strong> Touches billing/);
  for (const label of ["Approve", "Deny"]) {
    const button = [...host.querySelectorAll("button")].find((node) => node.textContent === label)!;
    await act(async () => button.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true })));
  }
  assert.deepEqual(decisions, [["ap_1", "approved", undefined], ["ap_1", "denied", undefined]]);
  await act(async () => root.unmount());
});

const planningAction = (id: string, action: Record<string, unknown>, status: PlanningAction["status"] = "pending"): PlanningAction =>
  ({ id, conversationId: "c", action, reason: `Because ${id}`, status, result: null, createdAt: at }) as PlanningAction;
const planningEvent = (seq: number, type: string, payload: Record<string, unknown>): PlanningEvent => ({ seq, turnId: "t", type, payload, createdAt: at });
const breakout: PlanningBreakout = {
  id: "b1", projectId: "p", parentConversationId: "c", parentConversationTitle: "PM", conversationId: "bc1", title: "Pricing",
  problem: "Which tier?", status: "returned", summary: "Two tiers", noteIds: ["n1"], actionIds: [], createdAt: at, updatedAt: at, returnedAt: at,
};
const session: NoteRefinementSession = {
  id: "nref_1", projectId: "p", conversationId: "c", status: "open", createdAt: at, updatedAt: at,
  notes: [{
    noteId: "n1", title: "Idea", noteStatus: "shaping", state: "proposed", reason: "", producedTickets: [{ id: "t9", title: "Made" }],
    proposals: [{ actionId: "a2", intent: "create", title: "Ship it", status: "pending", taskId: null }],
  }],
} as NoteRefinementSession;

test("planning widgets render from projected planning entries alone", () => {
  const actions = [planningAction("a1", { kind: "create_task", title: "New ticket", objective: "Do it", status: "backlog" })];
  const entries = chatEntriesFromPlanning([
    planningEvent(1, "panel.focus", { panel: "board", reason: "Look at the board" }),
    planningEvent(2, "action.proposed", { actionId: "a1" }),
    planningEvent(3, "action.result", { actionId: "a0", ok: true, action: { kind: "create_task", title: "Old" } }),
    planningEvent(4, "breakout.returned", { breakoutId: "b1" }),
    planningEvent(5, "breakout.opened", { breakoutId: "b_unknown", title: "Unlisted", problem: "Not loaded", conversationId: "bc2" }),
    planningEvent(6, "refinement.started", { sessionId: "nref_1" }),
  ], { actions, refinements: [session], breakout: null, breakouts: [breakout] }).filter((entry) => entry.kind === "widget");
  const rendered = entries.map((entry) => html(entry, planningWidgets));
  const expected = [
    /planning-focus-link.*Look at the board/,
    /planning-actions"><article data-action-id="a1" data-focused="false">.*New ticket.*Apply change/,
    /planning-action-link">Applied · Create task: Old/,
    /planning-breakout-card" data-breakout-status="returned" data-breakout-id="b1".*Returned findings.*Two tiers/,
    /data-breakout-status="open" data-breakout-id="b_unknown".*Unlisted.*Not loaded/,
    /refinement-session.*Ship it.*Approve proposal/,
  ];
  assert.equal(rendered.length, expected.length);
  rendered.forEach((markup, index) => assert.match(markup, expected[index]!, markup));
});

test("planning widgets act through ctx, never the store", async () => {
  const { ctx, decisions, opened } = recordingCtx();
  const action = await mount(widget("planning.action", { kind: "proposal", action: planningAction("a1", { kind: "delegate", taskId: "t1" }) }), planningWidgets, ctx);
  await action.click("Approve worker start");
  await action.click("Dismiss");
  await action.unmount();
  const card = await mount(widget("planning.breakout", { breakout }), planningWidgets, ctx);
  await card.click("Open breakout");
  await card.unmount();
  const refinement = await mount(widget("planning.refinement", { session }), planningWidgets, ctx);
  await refinement.click("Approve proposal");
  await refinement.click("Reject all");
  await refinement.click("Made");
  await refinement.unmount();
  const focus = await mount(widget("planning.focus", { focus: { panel: "workers", reason: "Workers" } }), planningWidgets, ctx);
  await focus.click("Workers");
  await focus.unmount();
  assert.deepEqual(decisions, [["a1", "apply", undefined], ["a1", "dismiss", undefined], ["nref_1", "apply", ["a2"]], ["nref_1", "dismiss", undefined]]);
  assert.deepEqual(opened, [
    { kind: "conversation", id: "bc1" },
    { kind: "task", id: "t9" },
    { kind: "focus", focus: { panel: "workers", reason: "Workers" } },
  ]);
});

const options = [
  { id: "o1", name: "Calm", summary: "Quiet", html: "<h1>Calm</h1>" },
  { id: "o2", name: "Bold", summary: "Loud", body: "## Bold" },
];
const directions = {
  id: "v_dir", reviewId: "r", stage: "directions", version: 1,
  artifact: { kind: "directions", format: "markdown", title: "Designs", body: "# Designs", options },
  mode: "html-prototype", packId: "p", harness: "claude", harnessReason: "", generator: "harness-v2", prompt: "", notes: "",
  status: "draft", approvedAt: null, approvedBy: null, createdAt: at,
};
const review = {
  id: "r", brief: "Improve checkout", createdAt: at, versions: [directions], gates: [],
  conversation: [
    { id: "e1", role: "user", kind: "brief", body: "# Improve checkout\nDetails", stage: null, versionId: null, createdAt: at },
    { id: "e2", role: "agent", kind: "question", body: "Who is it for?", stage: "brief", versionId: null, createdAt: at },
    { id: "e3", role: "agent", kind: "stage", body: "Two designs", stage: "directions", versionId: "v_dir", createdAt: at },
    { id: "e4", role: "system", kind: "handoff", body: "G2 approved — o1.", stage: "directions", versionId: null, createdAt: at },
    { id: "e5", role: "system", kind: "error", body: "The harness failed.", stage: null, versionId: null, createdAt: at },
  ],
} as unknown as DesignReviewView;

test("design widgets render from projected design entries alone", () => {
  const entries = chatEntriesFromDesign(review);
  const rendered = entries.map((entry) => html(entry, designWidgets));
  const expected = [
    /design-user-message.*You · Brief.*<p>Improve checkout<\/p>.*Read the full brief/,
    /DESIGN AGENT · BRIEF.*Who is it for\?.*design-question.*Open questions for you/,
    /DESIGN AGENT · DIRECTIONS.*Two designs.*Open the design canvas/,
    /design-canvas-grid.*Calm design preview.*Choose<\/button>.*design-canvas-philosophy.*Choose<\/button>/,
    /design-system-note design-system-note-handoff" role="status"><span>G2 approved — o1\./,
    /design-system-note design-system-note-error" role="alert"><span class="error-text-block"><span class="error-text-headline">The harness failed\./,
  ];
  assert.equal(rendered.length, expected.length);
  rendered.forEach((markup, index) => assert.match(markup, expected[index]!, markup));
  const chosen = html(widget("design.options", { options, chosenId: "o2" }), designWidgets);
  assert.equal((chosen.match(/disabled=""/g) ?? []).length, 2);
});

test("design widgets pick, reference and expand through ctx", async () => {
  const { ctx, decisions, opened } = recordingCtx();
  const grid = await mount(widget("design.options", { options }), designWidgets, ctx);
  await grid.click("Choose");
  await grid.click("Reference");
  await grid.click("Full screen");
  await grid.unmount();
  const stage = await mount(widget("design.stage", { body: "Designs", stage: "directions" }), designWidgets, ctx);
  await stage.click("Open the design canvas");
  await stage.unmount();
  assert.deepEqual(decisions, [["o1", "pick", undefined]]);
  assert.deepEqual(opened, [
    { kind: "design.option", id: "o1", mode: "reference" },
    { kind: "design.option", id: "o1", mode: "expand" },
    { kind: "design.canvas" },
  ]);
});

test("a busy ctx disables decisions", () => {
  const { ctx } = recordingCtx(true);
  const markup = html(widget("planning.action", { kind: "proposal", action: planningAction("a1", { kind: "create_task", title: "T" }) }), planningWidgets, ctx);
  assert.match(markup, /<button class="btn tiny primary" disabled="">Apply change/);
});
