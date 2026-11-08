import assert from "node:assert/strict";
import test from "node:test";
import { defaultChangeBody, resolveChangeRequest, type ChangeRequestSource } from "./change-request";

const source: ChangeRequestSource = {
  title: "Add notes",
  objective: "Let users create notes",
  summary: "Changed 3 files",
  branch: "agent/add-notes-ab12",
  stats: { filesChanged: 3, additions: 12, deletions: 2 },
};

test("the agent's title and description win over the platform defaults", () => {
  const resolved = resolveChangeRequest(source, {
    title: "  Add note creation  ",
    body: "Implements the create endpoint.",
    draft: true,
  });

  assert.deepEqual(resolved, {
    title: "Add note creation",
    body: "Implements the create endpoint.",
    draft: true,
  });
});

test("a completed run without a tool call still gets a usable default", () => {
  const resolved = resolveChangeRequest(source);

  assert.equal(resolved.title, "Add notes");
  assert.equal(resolved.draft, false);
  assert.match(resolved.body, /Let users create notes/);
  assert.match(resolved.body, /3 files, \+12 −2/);
  assert.match(resolved.body, /agent\/add-notes-ab12/);
});

test("an empty request falls back instead of producing a blank PR", () => {
  const resolved = resolveChangeRequest(source, { title: "   ", body: "  " });

  assert.equal(resolved.title, "Add notes");
  assert.equal(resolved.body, defaultChangeBody(source));
});
