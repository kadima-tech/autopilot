import assert from "node:assert/strict";
import test from "node:test";
import { PM_REPORT_EVENT } from "@autopilot/contracts";
import { LISTED_CLOSED_TICKETS, listedTickets, turnBrief } from "./planning-brief";

const reply = "Should the importer keep legacy ids? ".repeat(50);

function context() {
  return {
    plan: { body: "## Plan\nShip the importer", revision: 4 },
    project: { id: "p1", name: "One", description: "An importer", repositories: [] },
    settings: { autonomy: "review", instructions: "Keep changes small.", workerAdapter: "codex" },
    conventions: "Keep changes small.",
    taskCount: 4,
    tasks: [
      { id: "t1", title: "Importer", status: "in_progress", kind: "feature", needsDesign: false, designBlock: null, discovery: null, worker: "Codex", workerBlocking: false },
      { id: "t2", title: "Exporter", status: "backlog", kind: "feature", discovery: { state: "split_proposed" } },
      { id: "t3", title: "Old login", status: "done", kind: "feature" },
      { id: "t4", title: "Dropped idea", status: "cancelled", kind: "feature" },
    ],
    counts: { tasks: { in_progress: 1, backlog: 1, done: 1, cancelled: 1 }, workstreams: { running: 1, needs_action: 1, done: 1 }, notes: { raw: 1, promoted: 1 } },
    noteCount: 2,
    notes: [
      { id: "n1", title: "Idea", status: "raw", excerpt: "Try a CSV path", producedTickets: [] },
      { id: "n2", title: "Shipped", status: "promoted", excerpt: "Became t3", producedTickets: ["t3"] },
    ],
    workstreams: [
      { id: "w1", projectTaskId: "t1", title: "Importer", status: "needs_action", attentions: [{ kind: "clarification", severity: "normal", title: "Question", detail: "Legacy ids?", dedupeKey: "x" }], latestRun: { status: "completed", summary: reply, reply: `${reply} And the full answer.`, error: null } },
      { id: "w2", projectTaskId: "t2", title: "Exporter", status: "running", attentions: [], latestRun: { status: "running", summary: "Working through the exporter in detail", error: null } },
      { id: "w3", projectTaskId: "t3", title: "Old login", status: "done", attentions: [], latestRun: { status: "completed", summary: "Long finished history", error: null } },
    ],
    pendingActions: [{ id: "a1", action: { kind: "create_task", title: "Add CSV", objective: "x".repeat(3000) }, reason: "From note n1", createdAt: "now" }],
    harnesses: [
      {
        adapter: "codex", name: "Codex", status: "ready", detail: "fine", projectWorkerDefault: true,
        models: [{ id: "codex/a", label: "A", default: false }, { id: "codex/b", label: "B", default: true }],
        accounts: [
          { profileId: "work", name: "Work", account: "me", credentialStatus: "valid", usage: { status: "ok", plan: "pro", detail: "", stale: false, windows: [{ label: "day", usedPercent: 12 }, { label: "week", usedPercent: 91 }] } },
          { profileId: "home", name: "Home", account: "me", credentialStatus: "expired", usage: { status: "error", plan: null, detail: "Sign in again", stale: true, windows: [] } },
        ],
      },
      { adapter: "grok", name: "Grok", status: "missing", models: [], accounts: [] },
    ],
    recentPlanning: [
      { type: "user.message", payload: '{"text":"hello"}' },
      { type: PM_REPORT_EVENT, payload: "Importer needs an answer" },
    ],
    memoryCandidates: [{ id: "c1", statement: "Prefer CSV", evidence: "long evidence", tags: [], taskId: null }],
    memory: { memoryIds: ["mem_1"], note: "Relevant" },
    observedAt: "now",
  };
}

test("the brief puts what needs a decision first and keeps the reply a PM must answer", () => {
  const brief = turnBrief(context());
  assert.deepEqual(brief.needsDecision.workstreams.map((w: any) => w.id), ["w1"]);
  assert.equal(brief.needsDecision.workstreams[0].latestRun.summary, reply, "the worker's question is kept whole");
  assert.equal(brief.needsDecision.workstreams[0].latestRun.reply, `${reply} And the full answer.`, "the worker's reply, not only the run summary, reaches the PM");
  assert.deepEqual(brief.needsDecision.workstreams[0].attentions, [{ kind: "clarification", severity: "normal", title: "Question", detail: "Legacy ids?" }]);
  assert.deepEqual(brief.needsDecision.proposals, [{ id: "a1", kind: "create_task", title: "Add CSV", reason: "From note n1", createdAt: "now" }], "a proposal is identified, its objective lives in the context tool");
  assert.deepEqual(brief.needsDecision.memoryCandidates, [{ id: "c1", statement: "Prefer CSV" }]);
});

test("settled history is counted, not listed", () => {
  const brief = turnBrief(context());
  assert.deepEqual(brief.board.open.map((t: any) => t.id), ["t1", "t2"], "closed tickets leave the board index");
  assert.deepEqual(brief.board.counts, { in_progress: 1, backlog: 1, done: 1, cancelled: 1 });
  assert.deepEqual(brief.board.open[1].discovery, { state: "split_proposed" }, "an open discovery decision stays visible");
  assert.equal("needsDesign" in brief.board.open[0], false, "empty fields are dropped from the index");
  assert.deepEqual(brief.activeWork, [{ id: "w2", projectTaskId: "t2", title: "Exporter", status: "running" }], "moving work is an index without its run log");
  assert.deepEqual(brief.workstreamCounts, { running: 1, needs_action: 1, done: 1 });
  assert.doesNotMatch(JSON.stringify(brief), /Long finished history|Became t3/);
  assert.deepEqual(brief.notes.inbox, [{ id: "n1", title: "Idea", status: "raw", excerpt: "Try a CSV path" }], "only notes still to shape are listed");
});

test("the brief names usable harnesses and only the account limits that matter", () => {
  const brief = turnBrief(context());
  assert.deepEqual(brief.harnesses.ready, [{
    adapter: "codex", name: "Codex", projectWorkerDefault: true, defaultModel: "codex/b",
    accounts: [
      { profileId: "work", name: "Work", credentialStatus: "valid", nearLimit: [{ label: "week", usedPercent: 91 }] },
      { profileId: "home", name: "Home", credentialStatus: "expired", usage: { status: "error", detail: "Sign in again" } },
    ],
  }]);
  assert.deepEqual(brief.harnesses.unavailable, [{ adapter: "grok", name: "Grok", status: "missing" }]);
});

test("the brief keeps the plan, instructions once and recent worker reports", () => {
  const brief = turnBrief(context());
  assert.deepEqual(brief.plan, { body: "## Plan\nShip the importer", revision: 4 });
  assert.equal(brief.instructions, "Keep changes small.");
  assert.equal("instructions" in brief.settings, false);
  assert.equal(brief.conventions, undefined, "instructions are not repeated");
  assert.deepEqual(brief.recentReports, ["Importer needs an answer"], "the conversation already carries user messages");
  assert.deepEqual(brief.memory, { memoryIds: ["mem_1"], note: "Relevant" });
});

test("a project read lists every open ticket and caps only settled history", () => {
  const open = Array.from({ length: 250 }, (_, i) => ({ id: `o${i}`, status: i % 2 ? "backlog" : "planned" }));
  const closed = Array.from({ length: 250 }, (_, i) => ({ id: `c${i}`, status: i % 2 ? "done" : "cancelled" }));
  const listed = listedTickets([...closed.slice(0, 10), ...open, ...closed.slice(10)]);
  assert.deepEqual(listed.slice(0, open.length).map((t) => t.id), open.map((t) => t.id), "open tickets come first, none dropped");
  assert.equal(listed.length, open.length + LISTED_CLOSED_TICKETS);
  assert.ok(listed.slice(open.length).every((t) => t.status === "done" || t.status === "cancelled"));
});
