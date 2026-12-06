import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  keepPlaybookRecords,
  playbookPrompt,
  playbookRecordPrompt,
  playbookRecords,
  projectPlaybook,
} from "./project-playbook";

type Row = Record<string, any>;

const SOURCE = { runId: "run_1", workstreamId: "ws_1", at: "2026-11-19T10:00:00.000Z" };
const CAPTURE = "app --capture {out} --screen {route}";

test("an operator's change to an entry clears its agent mark; untouched entries keep theirs", () => {
  const configuration = {
    playbook: { capture: CAPTURE, test: "pnpm test", recorded: { capture: { by: "agent", ...SOURCE }, test: { by: "agent", ...SOURCE } } },
  };
  // The client sends the playbook back with one entry edited and no marks at all.
  const saved = keepPlaybookRecords(configuration, { playbook: { capture: CAPTURE, test: "pnpm test --all", rules: "Be kind." } });
  assert.deepEqual(Object.keys(playbookRecords(saved)), ["capture"]);
  assert.deepEqual(projectPlaybook(saved), { test: "pnpm test --all", capture: CAPTURE, rules: "Be kind." });

  // A client cannot invent a mark, and removing an entry removes its mark.
  const forged = keepPlaybookRecords({}, { playbook: { test: "x", recorded: { test: { by: "agent", runId: "r", at: "now" } } } });
  assert.deepEqual(playbookRecords(forged), {});
  assert.deepEqual(playbookRecords(keepPlaybookRecords(configuration, { playbook: { test: "pnpm test" } })), { test: { by: "agent", ...SOURCE } });

  // A save that never had a playbook gains none.
  assert.deepEqual(keepPlaybookRecords({ harness: 1 }, { harness: 2 }), { harness: 2 });
});

test("the prompt carries the playbook and an entry's note, and nothing when there is no playbook", () => {
  assert.equal(playbookPrompt(projectPlaybook({})), "");
  const configuration = {
    playbook: { test: "pnpm test", capture: CAPTURE, recorded: { capture: { by: "agent", ...SOURCE, note: "Web previews are drawn in." } } },
  };
  const prompt = playbookPrompt(projectPlaybook(configuration), playbookRecords(configuration));
  assert.match(prompt, /### Run the tests\npnpm test\n\n### Take a screenshot\napp --capture \{out\} --screen \{route\}\nNote: Web previews are drawn in\./);
  // The marks themselves are for the user, not the prompt.
  assert.doesNotMatch(prompt, /run_1|recorded/);
});

test("the run is told which entries the project lacks, and how to record one", () => {
  const empty = playbookRecordPrompt({});
  assert.match(empty, /has no run, test, capture entry yet/);
  assert.match(empty, /autopilot playbook set capture --command/);
  assert.match(empty, /must work with the screen locked or asleep/);
  assert.match(playbookRecordPrompt({ run: "a", test: "b" }), /has no capture entry yet/);
  assert.match(playbookRecordPrompt({ run: "a", test: "b", capture: "c {out}" }), /has run, test and capture entries/);
});
