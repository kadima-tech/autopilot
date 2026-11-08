import assert from "node:assert/strict";
import test from "node:test";
import {
  compareUpdates,
  MAX_UPDATE_COMMITS,
  parseCommitLog,
  updateError,
  type UpdateCommit,
} from "./update-compare";

const commits: UpdateCommit[] = [
  { sha: "bbb", subject: "Add update panel", date: "2026-11-08T10:00:00Z" },
  { sha: "aaa", subject: "Fix polling", date: "2026-11-07T10:00:00Z" },
];

test("parseCommitLog reads NUL-delimited git log records", () => {
  const parsed = parseCommitLog(
    "aaa111\u00002026-11-08T10:00:00Z\u0000Add update panel\n\n" +
      "bbb222\u00002026-11-07T10:00:00Z\u0000Fix polling\r\n",
  );

  assert.deepEqual(parsed, [
    { sha: "aaa111", subject: "Add update panel", date: "2026-11-08T10:00:00Z" },
    { sha: "bbb222", subject: "Fix polling", date: "2026-11-07T10:00:00Z" },
  ]);
});

test("compareUpdates reports a different commit with remote-only commits as behind", () => {
  const status = compareUpdates("oldsha", "newsha", commits);

  assert.equal(status.behind, true);
  assert.equal(status.currentSha, "oldsha");
  assert.equal(status.remoteSha, "newsha");
  assert.deepEqual(status.commits, commits);
});

test("compareUpdates is quiet when the running commit matches origin/main", () => {
  const status = compareUpdates("abc123", "abc123", commits);

  assert.equal(status.behind, false);
  assert.deepEqual(status.commits, commits);
});

test("compareUpdates does not offer a downgrade when the running commit is ahead", () => {
  const status = compareUpdates("previewsha", "mainsha", []);

  assert.equal(status.behind, false);
  assert.deepEqual(status.commits, []);
});

test("compareUpdates compares short and full SHAs without case sensitivity", () => {
  const status = compareUpdates("ABC123", "abc123", commits);

  assert.equal(status.behind, false);
});

test(`compareUpdates returns at most ${MAX_UPDATE_COMMITS} commits`, () => {
  const many = Array.from({ length: MAX_UPDATE_COMMITS + 5 }, (_, index) => ({
    sha: `sha-${index}`,
    subject: `Commit ${index}`,
    date: "2026-11-08T10:00:00Z",
  }));

  const status = compareUpdates("oldsha", "newsha", many);

  assert.equal(status.behind, true);
  assert.equal(status.commits.length, MAX_UPDATE_COMMITS);
  assert.deepEqual(status.commits, many.slice(0, MAX_UPDATE_COMMITS));
});

test("compareUpdates honours a custom limit", () => {
  const status = compareUpdates("oldsha", "newsha", commits, 1);

  assert.equal(status.commits.length, 1);
  assert.deepEqual(status.commits, commits.slice(0, 1));
});

test("updateError never claims an update is available", () => {
  const status = updateError("oldsha", "offline");

  assert.deepEqual(status, {
    behind: false,
    currentSha: "oldsha",
    remoteSha: "",
    commits: [],
    error: "offline",
  });
});
