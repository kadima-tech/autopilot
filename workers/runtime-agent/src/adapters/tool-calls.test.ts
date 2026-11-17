import assert from "node:assert/strict";
import test from "node:test";
import { EventPayloads } from "@autopilot/contracts";
import { streamRecorder } from "./stream-recorder";
import { editFromDiff, editFromHunks, editFromStrings, readRange, resultText, ToolCalls } from "./tool-calls";

test("a call and its result share a callId, and the result carries the time between them", () => {
  const recorder = streamRecorder();
  const tools = new ToolCalls(recorder.ctx.emit, recorder.now);
  tools.started({ callId: "c1", name: "Bash", args: { command: "ls" } });
  recorder.advance(8_000);
  tools.completed({ callId: "c1" }, { output: "a\nb", exitCode: 0 });

  assert.deepEqual(recorder.toolCalls(), [
    { name: "Bash", args: { command: "ls" }, ok: true, output: "", callId: "c1", phase: "started" },
    { name: "Bash", args: {}, ok: true, output: "a\nb", phase: "completed", callId: "c1", durationMs: 8_000, exitCode: 0 },
  ]);
  assert.equal(tools.count, 1, "the pair is one call");
  assert.equal(tools.pending("c1"), undefined);
  for (const payload of recorder.toolCalls()) EventPayloads["tool.call"].parse({ runId: "r1", ...payload });
});

test("the harness's own duration and event times win over the worker's clock", () => {
  const recorder = streamRecorder();
  const tools = new ToolCalls(recorder.ctx.emit, recorder.now);
  tools.started({ callId: "c1", name: "shell" }, 1_000);
  tools.completed({ callId: "c1" }, {}, 3_500);
  tools.started({ callId: "c2", name: "shell" });
  recorder.advance(10);
  tools.completed({ callId: "c2" }, { durationMs: 420.4 });
  assert.deepEqual(recorder.toolCalls().filter((call) => call.phase === "completed").map((call) => call.durationMs), [2_500, 420]);
});

test("a harness that only reports finished calls sends one completed event, with no invented duration", () => {
  const recorder = streamRecorder();
  const tools = new ToolCalls(recorder.ctx.emit, recorder.now);
  tools.completed({ callId: "c9", name: "shell", args: { command: "false" } }, { ok: false, output: "", exitCode: 1 });
  assert.deepEqual(recorder.toolCalls(), [
    { name: "shell", args: { command: "false" }, ok: false, output: "", phase: "completed", callId: "c9", exitCode: 1 },
  ]);
  assert.equal(tools.count, 1);
});

test("a loosely shaped tool event is a start until it has a result or a terminal status", () => {
  const recorder = streamRecorder();
  const tools = new ToolCalls(recorder.ctx.emit, recorder.now);
  tools.observe({ type: "tool_call", id: "t1", name: "grep", input: { pattern: "x" } });
  recorder.advance(300);
  tools.observe({ type: "tool_result", id: "t1", output: "hit", exit_code: 0 });
  tools.observe({ type: "tool", tool: { name: "write", input: { path: "a" } }, status: "error" });
  tools.observe({ type: "tool", tool: "list" });

  assert.deepEqual(recorder.toolCalls(), [
    { name: "grep", args: { pattern: "x" }, ok: true, output: "", callId: "t1", phase: "started" },
    { name: "grep", args: {}, ok: true, output: "hit", phase: "completed", callId: "t1", durationMs: 300, exitCode: 0 },
    { name: "write", args: { path: "a" }, ok: false, output: "", phase: "completed" },
    { name: "list", args: {}, ok: true, output: "" },
  ]);
  assert.equal(tools.count, 3);
});

test("a read's range comes from its numbered output, else from the offset and limit it asked for", () => {
  assert.deepEqual(readRange({}, "    84→fn a() {\n    85→}\n\n<system-reminder>note</system-reminder>"), { start: 84, end: 85 });
  assert.deepEqual(readRange({ offset: 10, limit: 5 }, "00010| a\n00011| b"), { start: 10, end: 11 });
  assert.deepEqual(readRange({ offset: 84, limit: 8 }, ""), { start: 84, end: 91 });
  assert.deepEqual(readRange({ limit: 100 }, "one\ntwo\nthree"), { start: 1, end: 3 }, "a short file ends where it ends");
  assert.equal(readRange({}, "plain text\n12: not a numbered read"), undefined);

  const recorder = streamRecorder();
  const tools = new ToolCalls(recorder.ctx.emit, recorder.now);
  tools.started({ callId: "r", name: "Read", args: { file_path: "a.rs", offset: 84, limit: 8 } });
  tools.completed({ callId: "r" }, { output: "    84→x\n    85→y" });
  tools.completed({ name: "Bash", args: { offset: 1, limit: 2 } }, { output: "1: x" });
  assert.deepEqual(recorder.toolCalls().map((call) => call.range), [undefined, { start: 84, end: 85 }, undefined]);
});

test("an edit is a unified diff with its line counts, from hunks, a diff or the two texts", () => {
  assert.deepEqual(
    editFromHunks("a.html", [{ oldStart: 3, oldLines: 2, newStart: 3, newLines: 3, lines: [" <p>", "-old", "+new", "+more"] }]),
    { path: "a.html", additions: 2, deletions: 1, diff: "--- a/a.html\n+++ b/a.html\n@@ -3,2 +3,3 @@\n <p>\n-old\n+new\n+more" },
  );
  const reported = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n---dashes\n+++pluses";
  assert.deepEqual(editFromDiff("x", reported), { path: "x", additions: 1, deletions: 1, diff: reported });
  assert.deepEqual(editFromStrings("a.ts", "keep\nold\ntail", "keep\nnew\nextra\ntail"), {
    path: "a.ts",
    additions: 2,
    deletions: 1,
    diff: "--- a/a.ts\n+++ b/a.ts\n@@\n keep\n-old\n+new\n+extra\n tail",
  });
  assert.deepEqual(editFromStrings("new.ts", "", "a\nb"), { path: "new.ts", additions: 2, deletions: 0, diff: "--- a/new.ts\n+++ b/new.ts\n@@\n+a\n+b" });
});

test("a result is text whether the harness sends a string, content blocks or a value", () => {
  assert.equal(resultText("plain"), "plain");
  assert.equal(resultText([{ type: "text", text: "one" }, { type: "image" }, "two"]), "one\ntwo");
  assert.equal(resultText({ matches: 2 }), '{"matches":2}');
  assert.equal(resultText(undefined), "");
});
