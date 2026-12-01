import assert from "node:assert/strict";
import test from "node:test";
import { chatForLease, leaseChat, leaseMessageHeader, readLeaseMessage } from "./worker-protocol";

test("a workstream lease grants only the tools it has an endpoint for", () => {
  const chat = leaseChat("workstream", { tools: { openChangeUrl: null, imageUrl: "http://api/image" } });
  assert.deepEqual(chat.toolGrants, [{ id: "image.add", url: "http://api/image" }]);
  assert.deepEqual(chat.promptParts, ["rules.worktree", "design.handoff", "tool.pr", "tool.image", "ui.a2ui"]);
  assert.equal(chat.workspace, "git-worktree");
  assert.equal(chat.contextFile, undefined);
  assert.equal(chat.output, undefined);
});

test("a conflict-fix run adds its rules right after the worktree rules", () => {
  assert.deepEqual(leaseChat("workstream", { conflictFix: true }).promptParts, [
    "rules.worktree",
    "rules.conflict-fix",
    "design.handoff",
    "tool.pr",
    "tool.image",
    "ui.a2ui",
  ]);
  assert.deepEqual(leaseChat("design", { conflictFix: true }).promptParts, ["role.design"]);
});

test("a breakout can refine a session it holds but not plan or configure; the PM can do both", () => {
  const tools = { openChangeUrl: null, imageUrl: "", planningUrl: "http://api/planning/tools" };
  const ids = (surface: "planning" | "breakout") => leaseChat(surface, { tools }).toolGrants.map((grant) => grant.id);
  assert.deepEqual(ids("planning"), ["planning.context", "planning.focus", "planning.action", "planning.plan", "planning.refine", "planning.note", "planning.config", "planning.memory", "planning.initiative", "planning.ask"]);
  // Initiatives are the PM thread's record; a breakout only reads them in context.
  assert.deepEqual(ids("breakout"), ["planning.context", "planning.focus", "planning.action", "planning.refine", "planning.note", "planning.memory"]);
  assert.equal(leaseChat("planning", { tools }).contextFile?.file, "project-context.txt");
});

test("shared-library grants replace the surface defaults and keep their pinned version", () => {
  const chat = leaseChat("workstream", {
    tools: { openChangeUrl: "http://api/pr", imageUrl: "http://api/image" },
    toolGrants: [{ id: "image.add", url: "http://api/image", version: 4 }],
  });
  assert.deepEqual(chat.toolGrants, [{ id: "image.add", url: "http://api/image", version: 4 }]);
  // The prompt only advertises the granted verb; an ungranted one is neither
  // callable nor promised.
  assert.ok(chat.promptParts.includes("tool.image"));
  assert.ok(!chat.promptParts.includes("tool.pr"));
});

test("design declares its context and output files and has no tools", () => {
  const chat = leaseChat("design");
  assert.deepEqual(chat.toolGrants, []);
  assert.equal(chat.contextFile?.file, "design-context.txt");
  assert.deepEqual(chat.output, { kind: "json-file", file: "design-artifact.json", maxBytes: 3 * 1024 * 1024 });
});

test("a v1 lease without chat derives the same chat a v2 control plane sends", () => {
  const tools = { openChangeUrl: "http://api/pr", imageUrl: "http://api/image", token: "t" };
  assert.deepEqual(chatForLease({ tools, conflictFix: true }), leaseChat("workstream", { tools, conflictFix: true }));
  assert.deepEqual(chatForLease({ purpose: "breakout", tools }), leaseChat("breakout", { tools }));
  const sent = leaseChat("planning");
  assert.equal(chatForLease({ purpose: "design", chat: sent }), sent);
});

test("lease message headers follow the control plane's protocol", () => {
  assert.deepEqual(leaseMessageHeader("event", "breakout", 1), { type: "planning.event" });
  assert.deepEqual(leaseMessageHeader("complete", "design", 1), { type: "design.complete" });
  assert.deepEqual(leaseMessageHeader("heartbeat", "workstream", 1), { type: "heartbeat" });
  assert.deepEqual(leaseMessageHeader("event", "breakout", 2), { type: "event", surface: "breakout" });
});

test("lease messages of both protocols read back to one kind and surface", () => {
  assert.deepEqual(readLeaseMessage({ type: "heartbeat" }), { kind: "heartbeat", surface: "workstream", agent: "workstream", protocol: 1 });
  assert.deepEqual(readLeaseMessage({ type: "planning.event" }), { kind: "event", surface: "planning", agent: "planning", protocol: 1 });
  assert.deepEqual(readLeaseMessage({ type: "design.complete" }), { kind: "complete", surface: "design", agent: "design", protocol: 1 });
  assert.deepEqual(readLeaseMessage({ type: "complete", surface: "design" }), { kind: "complete", surface: "design", agent: "design", protocol: 2 });
  assert.deepEqual(readLeaseMessage({ type: "event", surface: "acme.review/agent" }), { kind: "event", surface: null, agent: "acme.review/agent", protocol: 2 });
  // A completion reads the same with or without what a forge workspace reports.
  const completion = { type: "complete", surface: "workstream", runId: "r", leaseId: "l", epoch: 1, status: "completed", headSha: "abc" };
  const read = { kind: "complete", surface: "workstream", agent: "workstream", protocol: 2 };
  assert.deepEqual(readLeaseMessage(completion), read);
  const reported = { ...completion, diffStat: { files: 1, additions: 2, deletions: 0 }, changedPaths: ["a.ts"], mergesCleanly: null };
  assert.deepEqual(readLeaseMessage(reported), read);
  assert.deepEqual(readLeaseMessage({ type: "event", surface: "nope" }), { kind: "event", surface: null, agent: null, protocol: 2 });
  assert.equal(readLeaseMessage({ type: "hello" }), null);
  assert.equal(readLeaseMessage({ type: "planning.hello" }), null);
});

test("supervisor leases carry only their read-only role and round-trip their surface", () => {
  const chat = leaseChat("supervisor", {tools:{openChangeUrl:"http://api/pr",imageUrl:"http://api/image",planningUrl:"http://api/planning/tools"}});
  assert.deepEqual(chat.toolGrants, []);
  assert.deepEqual(chat.promptParts, ["role.supervisor", "ui.a2ui"]);
  assert.equal(chat.workspace, "scratch");
  assert.equal(chat.contextFile?.file, "portfolio-context.txt");
  assert.deepEqual(readLeaseMessage(leaseMessageHeader("complete","supervisor",2)), {kind:"complete",surface:"supervisor",agent:"supervisor",protocol:2});
});
