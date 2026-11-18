import assert from "node:assert/strict";
import test from "node:test";
import { feed, streamRecorder } from "../../workers/runtime-agent/src/adapters/stream-recorder";
import { claudeStream } from "./adapter";

const toolUse = (id: string, name: string, input: Record<string, unknown>) => ({
  type: "assistant",
  message: { content: [{ type: "tool_use", id, name, input }] },
});
const toolResult = (id: string, content: unknown, extra: Record<string, unknown> = {}, isError = false) => ({
  type: "user",
  message: { content: [{ type: "tool_result", tool_use_id: id, content, is_error: isError }] },
  ...extra,
});

function replay() {
  const recorder = streamRecorder();
  const stream = claudeStream(recorder.ctx, "acceptEdits", recorder.now);
  return { recorder, stream };
}

test("a Bash call is paired with its result: output, duration and exit code", () => {
  const { recorder, stream } = replay();
  feed(stream, toolUse("toolu_1", "Bash", { command: "rg widgets", description: "inspect conversation widgets" }));
  recorder.advance(8_000);
  feed(stream, toolResult("toolu_1", "activity.rs\ncomposer.rs", { tool_use_result: { stdout: "activity.rs\ncomposer.rs", stderr: "" } }));

  assert.deepEqual(recorder.toolCalls(), [
    { name: "Bash", args: { command: "rg widgets", description: "inspect conversation widgets" }, ok: true, output: "", callId: "toolu_1", phase: "started" },
    { name: "Bash", args: {}, ok: true, output: "activity.rs\ncomposer.rs", phase: "completed", callId: "toolu_1", durationMs: 8_000, exitCode: 0 },
  ]);
  assert.equal(stream.tools.count, 1);
});

test("a failed Bash call keeps the exit code Claude reports, and a background one has none", () => {
  const { recorder, stream } = replay();
  feed(
    stream,
    toolUse("toolu_1", "Bash", { command: "pnpm test" }),
    toolResult("toolu_1", "Exit code 2\n1 failing", {}, true),
    toolUse("toolu_2", "Bash", { command: "pnpm dev", run_in_background: true }),
    toolResult("toolu_2", "Command running in background"),
  );
  const [failed, background] = recorder.toolCalls().filter((call) => call.phase === "completed");
  assert.deepEqual([failed!.ok, failed!.exitCode, failed!.output], [false, 2, "Exit code 2\n1 failing"]);
  assert.deepEqual([background!.ok, "exitCode" in background!], [true, false]);
});

test("a Read records the lines it returned, from the structured result or the numbered text", () => {
  const { recorder, stream } = replay();
  feed(
    stream,
    toolUse("toolu_1", "Read", { file_path: "/repo/activity.rs", offset: 84, limit: 8 }),
    toolResult("toolu_1", [{ type: "text", text: "    84→fn a() {\n    85→}" }], {
      tool_use_result: { type: "text", file: { filePath: "/repo/activity.rs", content: "fn a() {\n}", numLines: 8, startLine: 84, totalLines: 200 } },
    }),
    toolUse("toolu_2", "Read", { file_path: "/repo/composer.rs" }),
    toolResult("toolu_2", "     1→use gpui;\n     2→\n     3→fn main() {}"),
  );
  const [structured, numbered] = recorder.toolCalls().filter((call) => call.phase === "completed");
  assert.deepEqual(structured!.range, { start: 84, end: 91 });
  assert.equal(structured!.output, "    84→fn a() {\n    85→}", "content blocks become text");
  assert.deepEqual(numbered!.range, { start: 1, end: 3 });
});

test("an Edit or Write records its diff and line counts", () => {
  const { recorder, stream } = replay();
  feed(
    stream,
    toolUse("toolu_1", "Write", { file_path: "/repo/preview.html", content: "<p>\nnew\nmore\n" }),
    toolResult("toolu_1", "The file was updated", {
      tool_use_result: {
        type: "update",
        filePath: "/repo/preview.html",
        structuredPatch: [{ oldStart: 1, oldLines: 2, newStart: 1, newLines: 3, lines: [" <p>", "-old", "+new", "+more"] }],
      },
    }),
    toolUse("toolu_2", "Edit", { file_path: "/repo/a.ts", old_string: "const a = 1;", new_string: "const a = 2;" }),
    toolResult("toolu_2", "The file was updated"),
    toolUse("toolu_3", "Write", { file_path: "/repo/new.ts", content: "a\nb" }),
    toolResult("toolu_3", "File created", { tool_use_result: { type: "create", filePath: "/repo/new.ts", content: "a\nb", structuredPatch: [] } }),
    toolUse("toolu_4", "Edit", { file_path: "/repo/a.ts", old_string: "x", new_string: "y" }),
    toolResult("toolu_4", "String to replace not found", {}, true),
  );
  const [patched, replaced, created, refused] = recorder.toolCalls().filter((call) => call.phase === "completed").map((call) => call.edit as any);
  assert.deepEqual(patched, {
    path: "preview.html",
    additions: 2,
    deletions: 1,
    diff: "--- a/preview.html\n+++ b/preview.html\n@@ -1,2 +1,3 @@\n <p>\n-old\n+new\n+more",
  });
  assert.deepEqual([replaced.additions, replaced.deletions], [1, 1]);
  assert.match(replaced.diff, /-const a = 1;\n\+const a = 2;$/);
  assert.deepEqual([created.path, created.additions, created.deletions], ["new.ts", 2, 0]);
  assert.equal(refused, undefined, "a failed edit changed nothing");
});

test("a result with no matching call is still recorded, and stream timestamps set the duration", () => {
  const { recorder, stream } = replay();
  feed(
    stream,
    toolResult("toolu_gone", "late"),
    { ...toolUse("toolu_1", "Grep", { pattern: "x" }), timestamp: "2026-11-17T10:00:00.000Z" },
    { ...toolResult("toolu_1", "3 matches"), timestamp: "2026-11-17T10:00:02.500Z" },
  );
  const calls = recorder.toolCalls();
  assert.deepEqual(calls[0], { name: "tool", args: {}, ok: true, output: "late", phase: "completed", callId: "toolu_gone" });
  assert.equal(calls[2]!.durationMs, 2_500);
});

const missingSession = { type: "result", subtype: "error_during_execution", is_error: true, num_turns: 0 };

test("a session that is not on this computer is reported for a fresh start, not as the run's error", () => {
  const recorder = streamRecorder();
  const stream = claudeStream({ ...recorder.ctx, resumeSessionId: "sess_elsewhere" }, "acceptEdits", recorder.now);
  feed(stream, missingSession);
  assert.equal(stream.resumeMissing, true);
  assert.equal(stream.lastError, "");
  assert.deepEqual(recorder.events, []);
});

test("the same failure is the run's error when no resume was asked for, or after the session started", () => {
  const cold = replay();
  feed(cold.stream, missingSession);
  assert.equal(cold.stream.resumeMissing, false);
  assert.equal(cold.stream.lastError, "error_during_execution");

  const recorder = streamRecorder();
  const resumed = claudeStream({ ...recorder.ctx, resumeSessionId: "sess_here" }, "acceptEdits", recorder.now);
  feed(resumed, { type: "system", subtype: "init", session_id: "sess_here" }, { ...missingSession, num_turns: 3 });
  assert.equal(resumed.resumeMissing, false);
  assert.equal(resumed.lastError, "error_during_execution");
});
