import assert from "node:assert/strict";
import test from "node:test";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { PLANNING_CONTEXT_MAX_LINE_LENGTH } from "@autopilot/contracts";
import { writePlanningContext } from "./planning-context";

test("the project-context file keeps long snapshot lines readable", async (t) => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-pm-context-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const file = path.join(dir, "project-context.txt");
  const snapshot = [
    "Current project snapshot:",
    `${"plan".repeat(5000)} END-OF-PLAN`,
    `${"x".repeat(12000)} END-OF-MESSAGE`,
    `${"😀".repeat(3000)} END-OF-EMOJI`,
  ].join("\n");

  await writePlanningContext(file, snapshot);
  const written = await readFile(file, "utf8");

  assert.doesNotMatch(written, /line truncated|characters truncated/);
  assert.ok(written.split("\n").every((line) => line.length <= PLANNING_CONTEXT_MAX_LINE_LENGTH));
  assert.equal(written.replace(/\n/g, ""), snapshot.replace(/\n/g, ""));
  assert.ok(written.includes("END-OF-PLAN"));
  assert.ok(written.includes("END-OF-MESSAGE"));
  assert.ok(written.includes("END-OF-EMOJI"));
});
