import assert from "node:assert/strict";
import test from "node:test";
import { feed, streamRecorder } from "../../workers/runtime-agent/src/adapters/stream-recorder";
import { dshStream } from "./adapter";

test("a DSH tool call and its result are two events under one callId", () => {
  const recorder = streamRecorder();
  const stream = dshStream(recorder.ctx, recorder.now);
  feed(stream, { type: "tool_call", callId: "call_1", tool: "shell", input: { command: "ls" } });
  recorder.advance(1_500);
  feed(
    stream,
    { type: "tool_result", callId: "call_1", status: "completed", result: "a\nb", exitCode: 0 },
    { type: "tool_call", callId: "call_2", tool: "read_file", input: { path: "a.rs", offset: 10, limit: 2 } },
    { type: "tool_result", callId: "call_2", status: "error", output: "no such file" },
    { type: "tool_call", callId: "call_3", tool: "read_file", input: { path: "b.rs", offset: 10, limit: 2 } },
    { type: "tool_result", callId: "call_3", result: "fn b() {\n}" },
  );

  assert.deepEqual(recorder.toolCalls(), [
    { name: "shell", args: { command: "ls" }, ok: true, output: "", callId: "call_1", phase: "started" },
    { name: "shell", args: {}, ok: true, output: "a\nb", phase: "completed", callId: "call_1", durationMs: 1_500, exitCode: 0 },
    { name: "read_file", args: { path: "a.rs", offset: 10, limit: 2 }, ok: true, output: "", callId: "call_2", phase: "started" },
    { name: "read_file", args: {}, ok: false, output: "no such file", phase: "completed", callId: "call_2", durationMs: 0 },
    { name: "read_file", args: { path: "b.rs", offset: 10, limit: 2 }, ok: true, output: "", callId: "call_3", phase: "started" },
    { name: "read_file", args: {}, ok: true, output: "fn b() {\n}", phase: "completed", callId: "call_3", durationMs: 0, range: { start: 10, end: 11 } },
  ]);
  assert.equal(stream.tools.count, 3);
});

test("an unrecognised DSH tool event is still reported", () => {
  const recorder = streamRecorder();
  const stream = dshStream(recorder.ctx, recorder.now);
  feed(stream, { type: "tool", tool: { name: "grep", input: { pattern: "x" } }, output: "hit", status: "completed" });
  assert.deepEqual(recorder.toolCalls(), [{ name: "grep", args: { pattern: "x" }, ok: true, output: "hit", phase: "completed" }]);
});
