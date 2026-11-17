import assert from "node:assert/strict";
import test from "node:test";
import { feed, streamRecorder } from "../../workers/runtime-agent/src/adapters/stream-recorder";
import { codexExecStream } from "./adapter";
import { codexToolItem } from "./codex-app-server";

test("`codex exec --json` commands are paired by item id and keep their exit code", () => {
  const recorder = streamRecorder();
  const stream = codexExecStream(recorder.ctx, recorder.now);
  feed(stream, { type: "item.started", item: { id: "item_1", type: "command_execution", command: "bash -lc 'pnpm test'", aggregated_output: "", exit_code: null, status: "in_progress" } });
  recorder.advance(3_200);
  feed(
    stream,
    { type: "item.completed", item: { id: "item_1", type: "command_execution", command: "bash -lc 'pnpm test'", aggregated_output: "2 failing\n", exit_code: 2, status: "failed" } },
    { type: "item.completed", item: { id: "item_2", type: "mcp_tool_call", server: "docs", tool: "search", arguments: { query: "leases" }, status: "completed" } },
    { type: "item.completed", item: { id: "item_3", type: "command_execution", command: "true", aggregated_output: "", exit_code: 0, status: "completed" } },
  );

  assert.deepEqual(recorder.toolCalls(), [
    { name: "shell", args: { command: "bash -lc 'pnpm test'" }, ok: true, output: "", callId: "item_1", phase: "started" },
    { name: "shell", args: {}, ok: false, output: "2 failing\n", phase: "completed", callId: "item_1", durationMs: 3_200, exitCode: 2 },
    { name: "search", args: { query: "leases" }, ok: true, output: "", phase: "completed", callId: "item_2" },
    { name: "shell", args: { command: "true" }, ok: true, output: "", phase: "completed", callId: "item_3", exitCode: 0 },
  ]);
  assert.equal(stream.tools.count, 3);
});

test("a long command output is passed on whole; the event cap bounds it", () => {
  const recorder = streamRecorder();
  const output = "x".repeat(5_000);
  feed(codexExecStream(recorder.ctx), { type: "item.completed", item: { id: "item_1", type: "command_execution", command: "cat big", aggregated_output: output, exit_code: 0 } });
  assert.equal(recorder.toolCalls()[0]!.output, output);
});

test("an app-server command item reads the same, with the duration Codex measured", () => {
  assert.deepEqual(
    codexToolItem({ id: "call_1", type: "commandExecution", command: "ls", aggregatedOutput: "a\n", exitCode: 0, durationMs: 41, status: "completed" }),
    { callId: "call_1", name: "shell", args: { command: "ls" }, ok: true, output: "a\n", exitCode: 0, durationMs: 41 },
  );
  assert.equal(codexToolItem({ type: "commandExecution", command: "x", exitCode: 3 })?.ok, false, "any non-zero exit is a failure");
  assert.equal(codexToolItem({ type: "agentMessage", text: "hi" }), null);
});
