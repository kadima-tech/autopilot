import assert from "node:assert/strict";
import test from "node:test";
import { feed, streamRecorder } from "../../workers/runtime-agent/src/adapters/stream-recorder";
import { antigravityStream } from "./adapter";

test("Antigravity prints text; a JSON tool line is reported with whatever it carries", () => {
  const recorder = streamRecorder();
  const stream = antigravityStream(recorder.ctx, recorder.now);
  stream.onLine("Reading the repository.");
  feed(
    stream,
    { type: "tool_call", tool: "shell", input: { command: "ls" } },
    { type: "tool_result", tool: "shell", output: "a\n", exitCode: 0, durationMs: 30 },
  );

  assert.equal(stream.lastText, "Reading the repository.");
  assert.deepEqual(recorder.toolCalls(), [
    { name: "shell", args: { command: "ls" }, ok: true, output: "" },
    { name: "shell", args: {}, ok: true, output: "a\n", phase: "completed", durationMs: 30, exitCode: 0 },
  ]);
});
