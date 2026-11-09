import assert from "node:assert/strict";
import test from "node:test";
import { appendLineChunk, appendTail, MAX_STDERR_CHARS } from "./buffers";

test("stderr keeps a bounded tail with a truncation marker", () => {
  let stderr = "";
  for (let i = 0; i < 100; i += 1) stderr = appendTail(stderr, `line ${i}\n`, 120);
  assert.ok(stderr.length <= 120);
  assert.match(stderr, /earlier output truncated/);
  assert.match(stderr, /line 99/);
  assert.doesNotMatch(stderr, /line 0\n/);
});

test("stderr under the limit is untouched", () => {
  assert.equal(appendTail("", "short", MAX_STDERR_CHARS), "short");
  assert.equal(appendTail("a", "b", MAX_STDERR_CHARS), "ab");
});

test("stdout splits complete lines and keeps the partial tail", () => {
  const lines: string[] = [];
  const rest = appendLineChunk("", "one\ntwo\nthr", (line) => lines.push(line));
  assert.deepEqual(lines, ["one", "two"]);
  assert.equal(rest, "thr");
});

test("a line with no newline is emitted when it grows past the cap", () => {
  const lines: string[] = [];
  const rest = appendLineChunk("", "x".repeat(50), (line) => lines.push(line), 20);
  assert.equal(rest, "");
  assert.equal(lines.length, 1);
  assert.match(lines[0]!, /output line truncated/);
  assert.ok(lines[0]!.startsWith("x".repeat(20)));
});
