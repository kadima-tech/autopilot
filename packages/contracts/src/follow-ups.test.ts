import assert from "node:assert/strict";
import test from "node:test";
import { cleanFollowUps, FOLLOW_UP_MAX_COUNT, FOLLOW_UP_MAX_LENGTH } from "./follow-ups";

test("follow-ups are trimmed, unique and non-empty", () => {
  assert.deepEqual(cleanFollowUps(["  Share counters ", "", "Share   counters", 4, null, "Document 429s"]), [
    "Share counters",
    "Document 429s",
  ]);
});

test("anything that is not a list means no follow-ups", () => {
  for (const value of [undefined, null, "Share counters", { 0: "x" }, 7]) assert.deepEqual(cleanFollowUps(value), []);
});

test("follow-ups are capped in number and length", () => {
  const many = Array.from({ length: FOLLOW_UP_MAX_COUNT + 4 }, (_, i) => `item ${i}`);
  assert.equal(cleanFollowUps(many).length, FOLLOW_UP_MAX_COUNT);
  assert.equal(cleanFollowUps(["x".repeat(FOLLOW_UP_MAX_LENGTH + 50)])[0]?.length, FOLLOW_UP_MAX_LENGTH);
});
