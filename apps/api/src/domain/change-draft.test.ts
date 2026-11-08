import assert from "node:assert/strict";
import test from "node:test";
import { gitlabDraft, stripGitLabDraftPrefix } from "./providers/gitlab";

test("GitLab draft state is read from the explicit flag or the title prefix", () => {
  assert.equal(gitlabDraft({ draft: true }), true);
  assert.equal(gitlabDraft({ work_in_progress: true }), true);
  assert.equal(gitlabDraft({ title: "Draft: Add notes" }), true);
  assert.equal(gitlabDraft({ title: "WIP: Add notes" }), true);
  assert.equal(gitlabDraft({ title: "[Draft] Add notes" }), true);
  assert.equal(gitlabDraft({ title: "Add notes" }), false);
  assert.equal(gitlabDraft({ title: "Drafting notes" }), false);
});

test("marking a GitLab merge request ready removes the draft marker from its title", () => {
  assert.equal(stripGitLabDraftPrefix("Draft: Add notes"), "Add notes");
  assert.equal(stripGitLabDraftPrefix("WIP: Add notes"), "Add notes");
  assert.equal(stripGitLabDraftPrefix("(draft) Add notes"), "Add notes");
  assert.equal(stripGitLabDraftPrefix("Add notes"), "Add notes");
});
