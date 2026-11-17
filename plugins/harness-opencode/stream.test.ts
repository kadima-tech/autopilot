import assert from "node:assert/strict";
import test from "node:test";
import { feed, streamRecorder } from "../../workers/runtime-agent/src/adapters/stream-recorder";
import { openCodeStream } from "./adapter";

const toolUse = (callID: string, tool: string, state: Record<string, unknown>) => ({
  type: "tool_use",
  sessionID: "ses_1",
  part: { type: "tool", callID, tool, state },
});

test("an OpenCode tool part is one completed call with its own timing, exit code and diff", () => {
  const recorder = streamRecorder();
  const stream = openCodeStream(recorder.ctx);
  const diff = "--- a.ts\n+++ a.ts\n@@ -1,1 +1,2 @@\n-old\n+new\n+more";
  feed(
    stream,
    toolUse("call_1", "bash", {
      status: "completed",
      input: { command: "pnpm test", description: "run the tests" },
      output: "ok\n",
      title: "run the tests",
      metadata: { exit: 0 },
      time: { start: 1_000, end: 9_000 },
    }),
    toolUse("call_2", "edit", {
      status: "completed",
      input: { filePath: "/repo/src/a.ts", oldString: "old", newString: "new\nmore" },
      output: "",
      metadata: { diff, filediff: { file: "/repo/src/a.ts" } },
      time: { start: 9_000, end: 9_040 },
    }),
    toolUse("call_3", "read", { status: "error", input: { filePath: "/repo/missing.ts" }, error: "File not found", time: { start: 1, end: 3 } }),
  );

  assert.deepEqual(recorder.toolCalls(), [
    { name: "bash", args: { command: "pnpm test", description: "run the tests" }, ok: true, output: "ok\n", phase: "completed", callId: "call_1", durationMs: 8_000, exitCode: 0 },
    {
      name: "edit",
      args: { filePath: "/repo/src/a.ts", oldString: "old", newString: "new\nmore" },
      ok: true,
      output: "",
      phase: "completed",
      callId: "call_2",
      durationMs: 40,
      edit: { path: "src/a.ts", additions: 2, deletions: 1, diff },
    },
    { name: "read", args: { filePath: "/repo/missing.ts" }, ok: false, output: "File not found", phase: "completed", callId: "call_3", durationMs: 2 },
  ]);
  assert.equal(stream.tools.count, 3);
  assert.deepEqual(recorder.events.filter((event) => event.type === "run.progress").map((event) => event.payload.message), ["bash: run the tests"]);
});
