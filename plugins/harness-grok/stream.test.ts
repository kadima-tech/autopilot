import assert from "node:assert/strict";
import test from "node:test";
import { feed, streamRecorder } from "../../workers/runtime-agent/src/adapters/stream-recorder";
import { grokStream } from "./adapter";

test("Grok tool events are paired when the stream gives an id, and keep exit code and duration when it gives them", () => {
  const recorder = streamRecorder();
  const stream = grokStream(recorder.ctx, recorder.now);
  feed(stream, { type: "tool_call", id: "call_1", name: "run_command", arguments: { command: "ls" } });
  recorder.advance(700);
  feed(
    stream,
    { type: "tool_result", id: "call_1", name: "run_command", output: "a\n", exit_code: 0 },
    { type: "tool_result", name: "read_file", status: "error", output: "denied", duration_ms: 12 },
  );

  assert.deepEqual(recorder.toolCalls(), [
    { name: "run_command", args: { command: "ls" }, ok: true, output: "", callId: "call_1", phase: "started" },
    { name: "run_command", args: {}, ok: true, output: "a\n", phase: "completed", callId: "call_1", durationMs: 700, exitCode: 0 },
    { name: "read_file", args: {}, ok: false, output: "denied", phase: "completed", durationMs: 12 },
  ]);
  assert.equal(stream.tools.count, 2);
});
