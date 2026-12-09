import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  chatEntriesFromDesign,
  chatEntriesFromDesignEvents,
  chatEntriesFromEvents,
  chatEntriesFromPlanning,
  chatEntriesFromWorkstreamEvents,
  continuesStreamedMessage,
  formatElapsed,
  STEP_NEVER_RAN,
  STEP_RAN_QUIETLY,
  STEP_TURNS_NOT_RECORDED,
  toolCallView,
  workstreamProjection,
  type ChatEntry,
  type ToolCallView,
} from "./chat";
import { designQuestionsText, type DesignReviewView, type DesignVersionView } from "./design-review";
import { capEventPayload, CommandPayloads, EVENT_TEXT_LIMITS, parseEvent, type StoredEvent } from "./index";
import { SUPERVISOR_ID } from "./supervisor";
import type { NoteRefinementSession, PlanningAction, PlanningBreakout, PlanningEvent } from "./planning";

/*
 * The expected grouping in this fixture was produced by running DetailPane's
 * own condenseActivity/firstTaskPromptSeq/runsWithAgentAnswer/summarizeActivity
 * (copied verbatim from the former workbench at cdd0ca1) over the same events. Activity
 * durations now also include the in-turn event that ended a burst, so a run
 * that idled before completing reports the real span.
 */
const fixture = JSON.parse(readFileSync(new URL("../../../crates/contracts/data/fixtures/workstream-events.json", import.meta.url), "utf8")) as {
  events: StoredEvent[];
  expected: { idle: unknown[]; live: unknown[] };
};

function detailPaneShape(entries: ChatEntry[]) {
  return entries.map((entry) => {
    if (entry.kind === "activity") {
      const activity = entry.activity!;
      return {
        kind: "group",
        id: entry.key,
        seqs: activity.entries.map((item) => item.seq),
        live: activity.live,
        label: activity.label,
        count: activity.events,
        latest: activity.latest,
        duration: activity.duration,
      };
    }
    const status = entry.widget?.type === "run.status" ? (entry.widget.data as { status: string; hasAnswer?: boolean }) : null;
    return {
      kind: "event",
      seq: entry.seq,
      type: entry.eventType,
      asPrompt: entry.eventType === "task.created" && entry.role === "user",
      hasAnswer: status?.status === "completed" ? Boolean(status.hasAnswer) : false,
    };
  });
}

test("the workstream projector groups exactly like DetailPane", () => {
  assert.deepEqual(detailPaneShape(chatEntriesFromWorkstreamEvents(fixture.events)), fixture.expected.idle);
  assert.deepEqual(detailPaneShape(chatEntriesFromWorkstreamEvents(fixture.events, { live: true })), fixture.expected.live);
});

test("a streamed message stored apart reads as one row; full messages stay their own", () => {
  const row = (seq: number, turn: string, payload: Record<string, unknown>): StoredEvent => ({
    seq, workstreamId: "ws_1", runId: turn, type: "agent.message", payload, actorId: "worker", createdAt: `2026-11-16T10:00:0${seq}Z`,
  });
  const events = [
    row(1, "r1", { text: "The ", partial: true }),
    row(2, "r1", { text: "The shared ", partial: true }),
    row(3, "r1", { text: "The shared rule.", partial: false }),
    row(4, "r2", { text: "Done" }),
    row(5, "r2", { text: "Done again" }),
  ];
  const texts = chatEntriesFromWorkstreamEvents(events).filter((entry) => entry.eventType === "agent.message").map((entry) => [entry.text, entry.seq]);
  assert.deepEqual(texts, [["The shared rule.", 1], ["Done", 4], ["Done again", 5]]);
  assert.equal(continuesStreamedMessage({ text: "Hello ", partial: true }, "Hello world"), true);
  assert.equal(continuesStreamedMessage({ text: "Hello ", partial: true }, "Goodbye"), false);
  assert.equal(continuesStreamedMessage({ text: "Hello " }, "Hello world"), false);
  assert.equal(continuesStreamedMessage({ text: "", partial: true }, "Hello"), false);
});

test("a finished burst measures to the in-turn event that ended it", () => {
  const at = (second: number) => new Date(Date.UTC(2026, 10, 11, 10, 0, second)).toISOString();
  const row = (seq: number, type: string, turnId: string | null, second: number, payload: Record<string, unknown>): StoredEvent => ({
    seq, workstreamId: "ws_1", runId: turnId, type, payload, actorId: "agent", createdAt: at(second),
  });
  const rows = [
    row(1, "tool.call", "run_1", 0, { name: "bash" }),
    row(2, "run.progress", "run_1", 5, {}),
    row(3, "agent.message", "run_1", 30, { text: "done" }),
    // A later prompt does not stretch the next run's burst.
    row(4, "tool.call", "run_2", 40, { name: "edit" }),
    row(5, "user.message", null, 400, { text: "again" }),
  ];
  const bursts = chatEntriesFromWorkstreamEvents(rows).flatMap((entry) => (entry.activity ? [entry.activity] : []));
  assert.equal(bursts[0]?.duration, "30s");
  assert.equal(bursts[1]?.duration, "");
});

test("a live duration advances with every now and never below one second", () => {
  const at = new Date(Date.UTC(2026, 10, 11, 10, 0, 0)).toISOString();
  assert.equal(formatElapsed(at, Date.parse(at)), "");
  assert.equal(formatElapsed(at, Date.parse(at) + 500), "1s");
  assert.equal(formatElapsed(at, Date.parse(at) + 65_000), "1m 5s");
  assert.equal(formatElapsed(at, Date.parse(at) + 3_600_000), "1h 0m");
});

test("a harness fallback is stated in the routing line", () => {
  const entries = chatEntriesFromWorkstreamEvents([
    {
      seq: 1,
      workstreamId: "ws_1",
      runId: null,
      type: "routing.decided",
      actorId: "system",
      createdAt: "2026-11-18T10:00:00Z",
      payload: { adapter: "claude", model: "claude/opus", modelReason: "requested model", harnessFallback: 'Fell back to "claude": "dsh" is not assigned to this project.', fallback: true },
    },
  ]);
  assert.equal(
    entries[0]?.text,
    'Routed to claude / claude/opus — Fell back to "claude": "dsh" is not assigned to this project. · requested model · fallback',
  );
});

test("workstream events classify into user, agent, system and widget entries", () => {
  const entries = chatEntriesFromWorkstreamEvents(fixture.events);
  const bySeq = new Map(entries.map((entry) => [entry.seq, entry]));

  const opening = bySeq.get(101)!;
  assert.equal(opening.role, "user");
  assert.equal(opening.text, "Retry transient failures in the fetcher.");
  assert.equal(opening.attachments?.[0]?.id, "att_1");

  const followUp = bySeq.get(121)!;
  assert.deepEqual([followUp.role, followUp.kind, followUp.text], ["system", "text", "Task created · low risk"]);

  assert.equal(bySeq.get(100)!.text, "Workstream created on autopilot/ws-1");
  assert.equal(bySeq.get(102)!.text, "Routed to claude / claude/sonnet");
  assert.equal(bySeq.get(117)!.role, "agent");
  assert.equal(bySeq.get(119)!.widget?.type, "change");
  assert.equal(bySeq.get(126)!.widget?.type, "approval");
  assert.equal((bySeq.get(127)!.widget?.data as { image: { caption: string } }).image.caption, "after");

  const burst = entries.find((entry) => entry.kind === "activity")!;
  assert.deepEqual(
    burst.activity!.entries.map((entry) => entry.widget?.type ?? entry.kind),
    ["run.progress", "thinking", "thinking", "tool.call", "tool.call", "file.changed", "test.result", "thinking", "test.result", "file.changed", "git.commit"],
  );
  assert.equal(burst.turnId, "run_1");
});

test("discovery's own account reaches the run conversation as one system text", () => {
  const message = "Discovery · Needs you · Decide how to proceed\n1. Make delivery idempotent — removes: duplicates";
  const entries = chatEntriesFromWorkstreamEvents([
    { seq: 1, workstreamId: "ws_1", runId: "run_1", type: "discovery.recorded", payload: { projectTaskId: "t1", status: "split_proposed", message }, actorId: "worker", createdAt: "2026-11-18T10:00:00.000Z" },
    { seq: 2, workstreamId: "ws_1", runId: null, type: "discovery.decided", payload: { projectTaskId: "t1", decision: "accept_risk", message: "Risk accepted by Ada." }, actorId: "Ada", createdAt: "2026-11-18T10:05:00.000Z" },
  ] as StoredEvent[]);
  assert.deepEqual(entries.map((entry) => [entry.role, entry.kind, entry.text]), [
    ["system", "text", message],
    ["system", "text", "Risk accepted by Ada."],
  ]);
});

test("a workflow step shows its turns, or says why it has none", () => {
  const row = (seq: number, type: string, payload: Record<string, unknown>, runId: string | null = null) =>
    ({ seq, workstreamId: "ws_review", runId, type, payload, actorId: "workflow", createdAt: "2026-12-09T10:00:00.000Z" }) as StoredEvent;
  const status = (seq: number, state: string, recordsTurns = false) =>
    row(seq, "step.status", { turnId: "nturn_1", status: state, message: `Review ${state}`, ...(recordsTurns ? { recordsTurns } : {}) });
  const texts = (rows: StoredEvent[]) => chatEntriesFromWorkstreamEvents(rows).flatMap((entry) => (entry.text === undefined ? [] : [entry.text]));
  const ran = [
    status(1, "queued", true),
    status(2, "running"),
    row(3, "tool.call", { name: "Read", output: "a" }, "nturn_1"),
    row(4, "agent.message", { text: "Approved." }, "nturn_1"),
    status(5, "completed"),
  ];
  assert.ok(chatEntriesFromWorkstreamEvents(ran).some((entry) => entry.activity));
  assert.deepEqual(texts(ran), ["Review queued", "Review running", "Approved.", "Review completed"]);
  assert.deepEqual(texts([status(1, "queued", true), status(2, "running")]), ["Review queued", "Review running"]);
  assert.equal(texts([status(1, "queued", true), status(2, "cancelled")]).at(-1), STEP_NEVER_RAN);
  assert.equal(texts([status(1, "queued", true), status(2, "running"), status(3, "completed")]).at(-1), STEP_RAN_QUIETLY);
  assert.equal(texts([status(1, "queued"), status(2, "running"), status(3, "completed")]).at(-1), STEP_TURNS_NOT_RECORDED);
  assert.deepEqual(texts([row(1, "git.pushed", { sha: "0123456789" })]), ["Pushed 0123456 to the forge"]);
});

test("a workflow delivery reads as its message", () => {
  const message = "pr.opened from Engineering reached no node";
  const entries = chatEntriesFromWorkstreamEvents([
    { seq: 1, workstreamId: "ws_1", runId: null, type: "workflow.delivered", payload: { event: "pr.opened", from: { id: "engineering", title: "Engineering" }, reached: [], message }, actorId: "workflow", createdAt: "2026-12-09T10:00:00.000Z" },
  ] as StoredEvent[]);
  assert.deepEqual(entries.map((entry) => [entry.role, entry.text]), [["system", message]]);
});

test("a push shows in the conversation; state the header shows does not", () => {
  const row = (seq: number, type: string, payload: Record<string, unknown>) =>
    ({ seq, workstreamId: "ws_1", runId: null, type, payload, actorId: "system", createdAt: "2026-11-22T10:00:00.000Z" }) as StoredEvent;
  const entries = chatEntriesFromWorkstreamEvents([
    row(1, "git.pushed", { sha: "0123456789abcdef" }),
    row(2, "change.observed", { status: { state: "open" } }),
    row(3, "workstream.workspace.chosen", { mode: "forge" }),
    row(4, "workstream.workspace.prepared", { branchBaseSha: null }),
    row(5, "workstream.workspace.failed", { error: "x" }),
    row(6, "workstream.state.baselined", { headSha: null, prStatus: null, unpushed: null, branchBaseSha: null, repoReady: true, workspaceMode: null }),
  ]);
  assert.deepEqual(entries.map((entry) => [entry.role, entry.text]), [["system", "Pushed 0123456 to the forge"]]);
});

test("projection is pure: same input, same output, input untouched", () => {
  const before = JSON.stringify(fixture.events);
  const shuffled = [...fixture.events].reverse();
  assert.deepEqual(chatEntriesFromWorkstreamEvents(shuffled), chatEntriesFromWorkstreamEvents(fixture.events));
  assert.equal(JSON.stringify(fixture.events), before);
});

const at = (minute: number) => new Date(Date.UTC(2026, 10, 11, 10, minute)).toISOString();
const planningEvent = (seq: number, type: string, payload: Record<string, unknown>, minute: number): PlanningEvent => ({
  seq,
  turnId: type === "user.message" ? null : "turn_1",
  type,
  payload,
  createdAt: at(minute),
});
const action = (id: string, status: PlanningAction["status"], minute: number): PlanningAction => ({
  id,
  conversationId: "conv_1",
  action: { kind: "create_task", title: `Ticket ${id}`, objective: "Outcome", status: "backlog" } as PlanningAction["action"],
  reason: "One outcome",
  status,
  result: null,
  createdAt: at(minute),
});
const session = (id: string, minute: number): NoteRefinementSession => ({
  id,
  projectId: "proj_1",
  conversationId: "conv_1",
  status: "open",
  notes: [],
  createdAt: at(minute),
  updatedAt: at(minute),
});
const breakout = (id: string, status: PlanningBreakout["status"]): PlanningBreakout => ({
  id,
  projectId: "proj_1",
  parentConversationId: "conv_1",
  parentConversationTitle: "Project manager",
  conversationId: `conv_${id}`,
  title: "Pricing",
  problem: "Decide usage pricing",
  status,
  summary: status === "returned" ? "Usage-based" : null,
  noteIds: [],
  actionIds: [],
  createdAt: at(0),
  updatedAt: at(0),
  returnedAt: null,
});

const planningEvents = [
  planningEvent(1, "user.message", { text: "Plan the release" }, 1),
  planningEvent(2, "turn.status", { status: "running" }, 1),
  planningEvent(3, "agent.progress", { message: "Reading context" }, 2),
  planningEvent(4, "panel.focus", { panel: "board", reason: "Compare priorities" }, 3),
  planningEvent(5, "action.proposed", { actionId: "act_1" }, 4),
  planningEvent(6, "action.proposed", { actionId: "act_gone" }, 4),
  planningEvent(7, "agent.message", { text: "I proposed one ticket." }, 6),
  planningEvent(8, "breakout.opened", { breakoutId: "bo_open" }, 7),
  planningEvent(9, "breakout.opened", { breakoutId: "bo_done" }, 7),
  planningEvent(10, "breakout.returned", { breakoutId: "bo_done", summary: "Usage-based" }, 8),
  planningEvent(11, "refinement.started", { sessionId: "ref_started" }, 9),
  planningEvent(12, "action.result", { actionId: "act_old", ok: true }, 10),
];
const planningDetail = {
  actions: [action("act_1", "pending", 4), action("act_gone", "superseded", 4), action("act_loose", "pending", 11)],
  refinements: [session("ref_started", 9), session("ref_unanchored", 5)],
  breakout: null,
  breakouts: [breakout("bo_open", "open"), breakout("bo_done", "returned")],
};

test("planning entries follow the PM transcript order with refinements in place", () => {
  const entries = chatEntriesFromPlanning(planningEvents, planningDetail);
  assert.deepEqual(entries.map((entry) => entry.key), [
    "event-1",
    "activity:turn_1:3",
    "event-4",
    "event-5-act_1",
    "refinement-ref_unanchored",
    "event-7",
    "event-8",
    "event-10",
    "event-11",
    "event-12",
    "action-act_loose",
  ]);
  assert.deepEqual(entries.map((entry) => entry.widget?.type ?? entry.kind), [
    "text",
    "activity",
    "planning.focus",
    "planning.action",
    "planning.refinement",
    "text",
    "planning.breakout",
    "planning.breakout",
    "planning.refinement",
    "planning.action",
    "planning.action",
  ]);
});

test("planning widget data carries what the cards render: the outcome's action and a session's proposals", () => {
  const applied = action("act_old", "applied", 10);
  const proposal = action("act_ref", "pending", 9);
  const started = {
    ...session("ref_started", 9),
    notes: [{ noteId: "n1", title: "Note", noteStatus: "raw", state: "proposed", reason: "", producedTickets: [], proposals: [{ actionId: "act_ref", intent: "create", title: "T" }] }],
  } as unknown as NoteRefinementSession;
  const entries = chatEntriesFromPlanning(planningEvents, {
    ...planningDetail,
    actions: [...planningDetail.actions, applied, proposal],
    refinements: [started],
  });
  const outcome = entries.find((entry) => entry.key === "event-12")?.widget?.data as { action: PlanningAction | null };
  assert.equal(outcome.action, applied);
  const refinement = entries.find((entry) => entry.key === "event-11")?.widget?.data as { actions: PlanningAction[] };
  assert.deepEqual(refinement.actions, [proposal]);
});

test("an older planning page leaves out entries that only belong to the newest page", () => {
  const keys = chatEntriesFromPlanning(planningEvents, planningDetail, { latestPage: false }).map((entry) => entry.key);
  assert.equal(keys.includes("refinement-ref_unanchored"), false);
  assert.equal(keys.includes("action-act_loose"), false);
});

test("inside a breakout the return card is left to the banner", () => {
  const entries = chatEntriesFromPlanning(planningEvents, { ...planningDetail, breakout: breakout("bo_done", "returned") });
  assert.equal(entries.some((entry) => entry.key === "event-10"), false);
});

const version = (id: string, stage: DesignVersionView["stage"], minute: number, artifact: Partial<DesignVersionView["artifact"]> = {}, notes = ""): DesignVersionView => ({
  id,
  reviewId: "dreview_1",
  stage,
  version: 1,
  artifact: { kind: stage, format: "markdown", title: `${stage} output`, body: "## Heading\n\nThe first paragraph.", ...artifact } as DesignVersionView["artifact"],
  mode: "annotated-spec",
  packId: null,
  harness: "claude",
  harnessReason: "",
  generator: "agent",
  prompt: "",
  notes,
  status: "draft",
  approvedAt: null,
  approvedBy: null,
  createdAt: at(minute),
});
const directions = version("dver_dir", "directions", 3, {
  options: [
    { id: "opt_a", name: "Calm", summary: "Quiet layout" },
    { id: "opt_b", name: "Bold", summary: "Loud layout" },
  ],
});
const review = {
  brief: "# Checkout\nMake checkout faster",
  createdAt: at(0),
  versions: [version("dver_brief", "brief", 1), directions],
  gates: [{ id: "gate_1", reviewId: "dreview_1", gate: "g1", versionId: "dver_brief", decision: "approved", directionId: null, note: "", actorId: "u", createdAt: at(2) }],
} as unknown as DesignReviewView;

test("a derived design conversation becomes brief, stage, gate and options entries", () => {
  const entries = chatEntriesFromDesign(review);
  assert.deepEqual(entries.map((entry) => [entry.key, entry.widget?.type ?? entry.kind]), [
    ["brief", "design.brief"],
    ["stage-dver_brief", "design.stage"],
    ["gate-gate_1", "design.gate"],
    ["stage-dver_dir", "design.stage"],
    ["options-dver_dir", "design.options"],
  ]);
  const options = entries.at(-1)!.widget!.data as { options: Array<{ id: string }> };
  assert.deepEqual(options.options.map((option) => option.id), ["opt_a", "opt_b"]);
  assert.match(String((entries[3]!.widget!.data as { body: string }).body), /I worked out 2 designs: Calm, Bold/);
});

test("a recorded design conversation is used as sent", () => {
  const entries = chatEntriesFromDesign({
    ...review,
    conversation: [
      { id: "brief", role: "user", kind: "brief", body: "Brief", stage: null, versionId: null, createdAt: at(0) },
      { id: "note-x", role: "user", kind: "message", body: "Make it calmer", stage: "directions", versionId: "x", createdAt: at(1) },
      { id: "questions-y", role: "agent", kind: "question", body: "- Which market?", stage: "brief", versionId: "y", createdAt: at(1) },
      { id: "error-z", role: "system", kind: "error", body: "The Spec run failed.", stage: "spec", versionId: null, createdAt: at(2) },
    ],
  });
  assert.deepEqual(entries.map((entry) => [entry.role, entry.widget?.type ?? entry.kind]), [
    ["user", "design.brief"],
    ["user", "text"],
    ["agent", "design.question"],
    ["system", "error"],
  ]);
  assert.equal("questions" in (entries[2]!.widget!.data as object), false, "Markdown-only questions stay as they were");
});

test("structured design questions carry their choices, turn and answered state", () => {
  const questions = [{ id: "tier", prompt: "Which tier?", options: ["Free", "Pro"], assumption: "Pro" }];
  const entries = chatEntriesFromDesign({
    ...review,
    conversation: [
      { id: "questions-t1", role: "agent", kind: "question", body: designQuestionsText(questions), stage: "brief", versionId: null, turnId: "t1", questions, answered: false, createdAt: at(1) },
    ],
  });
  assert.deepEqual(entries[0]!.widget!.data, {
    stage: "brief",
    versionId: null,
    body: "1. Which tier?\n   Options: Free · Pro\n   If unanswered: Pro",
    questions,
    answered: false,
    turnId: "t1",
  });
});

test("the planning transcript shows each turn's latest agent message once the full stream is stored", () => {
  const stream = [
    ...planningEvents.slice(0, 2),
    planningEvent(2.1, "agent.thinking", { text: "Weighing it" }, 2),
    planningEvent(2.2, "tool.call", { name: "bash" }, 2),
    planningEvent(2.3, "agent.message", { text: "I proposed" }, 3),
    ...planningEvents.slice(2),
  ];
  const entries = chatEntriesFromPlanning(stream, planningDetail);
  assert.deepEqual(entries.filter((entry) => entry.eventType === "agent.message").map((entry) => entry.text), ["I proposed one ticket."]);
  assert.deepEqual(
    entries.filter((entry) => entry.kind !== "activity").map((entry) => entry.key),
    chatEntriesFromPlanning(planningEvents, planningDetail).filter((entry) => entry.kind !== "activity").map((entry) => entry.key),
    "the raw stream does not change the rest of the PM transcript",
  );
  const bursts = entries.filter((entry) => entry.kind === "activity");
  assert.equal(bursts.length, 1, "a superseded draft does not split the activity around it");
  assert.deepEqual(bursts[0]!.activity!.entries.map((entry) => entry.eventType), ["tool.call", "agent.progress"]);
});

const row = (seq: number, type: string, payload: Record<string, unknown>, second: number, turnId: string | null = "t1") => ({
  seq,
  type,
  payload,
  turnId,
  createdAt: new Date(Date.UTC(2026, 10, 11, 10, 0, second)).toISOString(),
});
const noDetail = { actions: [], refinements: [], breakout: null, breakouts: [] };
const toolData = (entry: ChatEntry) => entry.widget!.data as ToolCallView;

test("a call and its result fold into one entry that carries the command, output, duration and exit code", () => {
  const entries = chatEntriesFromEvents(workstreamProjection, [
    row(1, "tool.call", { name: "Bash", callId: "c1", phase: "started", args: { command: "ls -la\necho done", description: "inspect conversation widgets" } }, 0),
    row(2, "tool.call", { name: "Bash", callId: "c1", phase: "completed", args: {}, ok: true, output: "", exitCode: 0, durationMs: 8000 }, 9),
    row(3, "tool.call", { name: "Read", callId: "c2", phase: "started", args: { file_path: "/src/activity.rs", offset: 84, limit: 8 } }, 10),
    row(4, "tool.call", { name: "Read", callId: "c2", phase: "completed", output: "    84→fn a()", range: { start: 84, end: 91 } }, 12),
    row(5, "tool.call", { name: "Write", callId: "c3", phase: "started", args: { file_path: "conversation-preview.html" } }, 13),
    row(6, "tool.call", { name: "Write", callId: "c3", phase: "completed", edit: { path: "conversation-preview.html", additions: 2, deletions: 1, diff: "@@\n-a\n+b\n+c" } }, 13),
    row(7, "tool.call", { name: "Read", callId: "c4", phase: "started", args: { file_path: "composer.rs" } }, 14),
  ], { live: true });
  const activity = entries[0]!.activity!;
  assert.equal(activity.events, 4, "a call and its result count once");
  assert.deepEqual(activity.entries.map((entry) => entry.seq), [1, 3, 5, 7], "each call stays where it started");
  const [bash, read, write, pending] = activity.entries.map(toolData);
  assert.deepEqual(bash, {
    name: "Bash",
    ok: true,
    status: "completed",
    content: "recorded",
    callId: "c1",
    durationMs: 8000,
    exitCode: 0,
    intent: "inspect conversation widgets",
    args: { command: "ls -la\necho done", description: "inspect conversation widgets" },
    command: "ls -la\necho done",
    output: "",
  });
  assert.deepEqual([read!.intent, read!.range, read!.durationMs, read!.output], ["activity.rs", { start: 84, end: 91 }, 2000, "    84→fn a()"]);
  assert.deepEqual(write!.edit, { path: "conversation-preview.html", additions: 2, deletions: 1, diff: "@@\n-a\n+b\n+c" });
  assert.deepEqual([pending!.status, pending!.content], ["started", "missing"]);
});

test("a tool call stored before pairing still parses and projects, its empty output not taken for a result", () => {
  const old = parseEvent({ type: "tool.call", payload: { runId: "r1", name: "Read", args: { file_path: "composer.rs" } } });
  assert.deepEqual(old.payload, { runId: "r1", name: "Read", args: { file_path: "composer.rs" }, ok: true, output: "" });
  const entries = chatEntriesFromEvents(workstreamProjection, [
    row(1, "tool.call", old.payload as Record<string, unknown>, 0),
    row(2, "tool.call", { name: "shell", args: { command: "ls" }, ok: false, output: "boom" }, 1),
  ]);
  const [read, shell] = entries[0]!.activity!.entries.map(toolData);
  assert.deepEqual([read!.status, read!.content, read!.intent, read!.durationMs], ["completed", "missing", "composer.rs", undefined]);
  assert.deepEqual([shell!.ok, shell!.content, shell!.output, shell!.command], [false, "recorded", "boom", "ls"]);
});

test("PM and breakout chats show activity with the tool's name, duration and outcome but never its arguments or output", () => {
  const entries = chatEntriesFromPlanning([
    row(1, "user.message", { text: "Plan" }, 0),
    row(2, "agent.progress", { message: "Reviewing project context" }, 1),
    row(3, "tool.call", { name: "Bash", callId: "c1", phase: "started", args: { command: "cat .env", description: "read secrets" } }, 2),
    row(4, "agent.thinking", { text: "private reasoning" }, 3),
    row(5, "tool.call", { name: "Bash", callId: "c1", phase: "completed", ok: false, output: "TOKEN=hunter2", exitCode: 1, range: { start: 1, end: 2 }, edit: { path: ".env", additions: 1, deletions: 0, diff: "+x" } }, 4),
  ], noDetail, { live: true });
  assert.deepEqual(entries.map((entry) => entry.kind), ["text", "activity"]);
  const activity = entries[1]!.activity!;
  assert.equal(activity.live, true);
  assert.equal(activity.label, "Failed Bash · 1 lines");
  assert.deepEqual(activity.entries.map((entry) => entry.widget!.data), [
    { message: "Reviewing project context" },
    { name: "Bash", ok: false, status: "completed", content: "withheld", callId: "c1", durationMs: 2000, exitCode: 1 },
  ]);
  assert.doesNotMatch(JSON.stringify(entries), /hunter2|cat \.env|read secrets|private reasoning/);
  assert.deepEqual(
    toolCallView({ name: "Bash", args: { command: "x" }, output: "y", range: { start: 1, end: 2 }, edit: { path: "a" } }, "intent"),
    { name: "Bash", ok: true, status: "completed", content: "withheld" },
  );
});

test("a design chat folds the same activity as a workstream", () => {
  const entries = chatEntriesFromDesignEvents(review, [
    row(1, "tool.call", { name: "Read", args: { file_path: "a.css" }, output: "x" }, 0, "exec_1"),
    row(2, "file.changed", { path: "a.css", additions: 1, deletions: 0 }, 1, "exec_1"),
    row(3, "turn.status", { status: "completed" }, 5, "exec_1"),
  ], { latestPage: false });
  assert.equal(entries.length, 1);
  assert.equal(entries[0]!.activity!.summary, "2 actions · 1 file");
  assert.equal(entries[0]!.activity!.duration, "5s", "the turn's end still closes the burst");
});

test("a tool call's output and diff are capped, keeping both ends; small calls are untouched", () => {
  const small = { name: "Bash", output: "ok", edit: { path: "a", additions: 1, deletions: 0, diff: "+a" } };
  assert.equal(capEventPayload("tool.call", small), small);
  const limit = EVENT_TEXT_LIMITS["tool.call"]!.output!;
  const long = `start${"x".repeat(limit)}end`;
  const capped = capEventPayload("tool.call", { name: "Bash", output: long, edit: { path: "a", additions: 1, deletions: 0, diff: long } });
  const edit = capped.edit as { path: string; diff: string };
  for (const text of [capped.output as string, edit.diff]) {
    assert.ok(text.length < long.length + 40 && text.startsWith("start") && text.endsWith("end"));
    assert.match(text, /characters truncated/);
  }
  assert.equal(edit.path, "a");
});

test("a design message renders once, at send time, before the response that answers it", () => {
  const sent = {
    ...review,
    conversation: [
      { id: "brief", role: "user", kind: "brief", body: "Brief", stage: null, versionId: null, createdAt: at(0) },
      { id: "note-v2", role: "user", kind: "message", body: "Make it calmer", stage: "directions", versionId: "v2", turnId: "exec_2", createdAt: at(1) },
      { id: "stage-v2", role: "agent", kind: "stage", body: "Directions ready", stage: "directions", versionId: "v2", createdAt: at(3) },
    ],
  } as unknown as DesignReviewView;
  const rows = [
    { seq: 1, type: "user.message", payload: { text: "Make it calmer" }, createdAt: at(1), turnId: "exec_2" },
    { seq: 2, type: "agent.message", payload: { text: "Directions ready" }, createdAt: at(3), turnId: "exec_2" },
  ];
  const entries = chatEntriesFromDesignEvents(sent, rows, { storedUserTurns: new Set(["exec_2"]) });
  assert.deepEqual(
    entries.map((entry) => [entry.key, entry.role, entry.text ?? entry.widget?.type]),
    [
      ["brief", "user", "design.brief"],
      ["event-1", "user", "Make it calmer"],
      ["stage-v2", "agent", "design.stage"],
      ["event-2", "agent", "Directions ready"],
    ],
  );
  assert.equal(entries.filter((entry) => entry.text === "Make it calmer").length, 1, "the derived note does not repeat the stored message");
  assert.ok(entries.findIndex((entry) => entry.key === "event-1") < entries.findIndex((entry) => entry.key === "event-2"));

  // A review recorded before messages were stored still derives the note from
  // the turn's send time, not the stage version's completion time.
  const legacy = chatEntriesFromDesign(sent);
  assert.deepEqual(
    legacy.filter((entry) => entry.role === "user").map((entry) => [entry.key, entry.createdAt]),
    [["brief", at(0)], ["note-v2", at(1)]],
  );
});

test("a design review with a stored stream places the record entries among the agent rows", () => {
  const rows = [
    { seq: 1, type: "agent.thinking", payload: { text: "Reading" }, createdAt: at(1), turnId: "exec_1" },
    { seq: 2, type: "tool.call", payload: { name: "write" }, createdAt: at(1), turnId: "exec_1" },
    { seq: 3, type: "agent.message", payload: { text: "Directions ready" }, createdAt: at(3), turnId: "exec_2" },
  ];
  const entries = chatEntriesFromDesignEvents(review, rows);
  assert.deepEqual(entries.map((entry) => entry.key), [
    "brief",
    "stage-dver_brief",
    "activity:exec_1:1",
    "gate-gate_1",
    "stage-dver_dir",
    "options-dver_dir",
    "event-3",
  ]);
  assert.deepEqual(chatEntriesFromDesignEvents(review, []), chatEntriesFromDesign(review), "legacy reviews stay derived");
  assert.deepEqual(
    chatEntriesFromDesignEvents(review, rows, { latestPage: false }).map((entry) => entry.key),
    ["activity:exec_1:1", "event-3"],
  );
});

test("a design run's tool approval is the shared approval card", () => {
  const rows = [
    { seq: 1, type: "approval.requested", payload: { approvalId: "apv_1", action: "tool", title: "Run python3" }, createdAt: at(4), turnId: "exec_3" },
    { seq: 2, type: "approval.resolved", payload: { approvalId: "apv_1", decision: "approved" }, createdAt: at(4), turnId: "exec_3" },
  ];
  const approvals = chatEntriesFromDesignEvents(review, rows).filter((entry) => entry.widget?.type === "approval");
  assert.deepEqual(approvals.map((entry) => [entry.key, (entry.widget?.data as { approvalId?: string }).approvalId]), [
    ["event-1", "apv_1"],
    ["event-2", "apv_1"],
  ]);
});

test("a configuration request shows masked presence and folds later writes", () => {
  const request = {
    id: "cfg_1",
    projectId: "proj_1",
    conversationId: "conv_1",
    key: "jev-api-key",
    name: "Jev API key",
    purpose: "Automatic model routing needs it.",
    destination: "Jev model routing",
    secret: true,
    required: true,
    requestedScope: "project",
    status: "pending",
    valueScope: null,
    setBy: null,
    setAt: null,
    createdAt: at(1),
    updatedAt: at(1),
  };
  const events = [
    planningEvent(1, "config.requested", { request }, 1),
    planningEvent(2, "config.updated", { requestId: "cfg_1", status: "set", scope: "project", setBy: "local-user", setAt: at(2) }, 2),
  ];
  const entries = chatEntriesFromPlanning(events, {
    actions: [],
    refinements: [],
    breakout: null,
    breakouts: [],
  });
  assert.equal(entries.length, 1, "the update folds into the request card");
  const widget = entries[0]!.widget!;
  assert.equal(widget.type, "config.request");
  const data = widget.data as { request: Record<string, unknown> };
  assert.equal(data.request.status, "set");
  assert.equal(data.request.valueScope, "project");
  assert.equal(data.request.setBy, "local-user");
  // Only presence metadata is projected; no event ever carries a value.
  assert.equal("value" in data.request, false);
  assert.equal(JSON.stringify(entries).includes("super-secret"), false);
});

test("a planning message keeps the images it carried", () => {
  const attached = planningEvent(50, "user.message", {
    text: "This one",
    attachments: [{ id: "att_1", name: "screen.png", mimeType: "image/png", size: 12 }],
  }, 20);
  const entries = chatEntriesFromPlanning([...planningEvents, attached], planningDetail);
  const entry = entries.find((candidate) => candidate.key === "event-50");
  assert.deepEqual(entry?.attachments, [{ id: "att_1", name: "screen.png", mimeType: "image/png", size: 12 }]);
});

test("a design reply keeps the images it carried", () => {
  const rows = [{
    seq: 1,
    type: "user.message",
    payload: { text: "Match this", attachments: [{ id: "att_2", name: "brief.png", mimeType: "image/png", size: 9 }] },
    createdAt: at(1),
    turnId: "turn_1",
  }];
  const entries = chatEntriesFromDesignEvents(review, rows);
  const entry = entries.find((candidate) => candidate.key === "event-1");
  assert.deepEqual(entry?.attachments, [{ id: "att_2", name: "brief.png", mimeType: "image/png", size: 9 }]);
});

test("the Head of Product keeps a harness choice, but sends and stops only through its own routes", () => {
  const ref = { surface: "supervisor", id: SUPERVISOR_ID };
  assert.equal(CommandPayloads["chat.harness.select"].safeParse({ ref, adapter: "codex", model: "gpt-5" }).success, true);
  assert.equal(CommandPayloads["chat.harness.select"].safeParse({ ref, adapter: null }).success, true);
  assert.equal(CommandPayloads["chat.send"].safeParse({ ref, text: "Hi", requestKey: "k" }).success, false);
  assert.equal(CommandPayloads["chat.stop"].safeParse({ ref }).success, false);
});
