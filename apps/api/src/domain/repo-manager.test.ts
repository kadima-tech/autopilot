import test from "node:test";
import assert from "node:assert/strict";
import { baseRefFor } from "./repo-manager";

test("a remote repository bases new work on the fetched origin ref", () => {
  assert.equal(baseRefFor("https://github.com/acme/notes.git", "main"), "refs/remotes/origin/main");
});

test("the configured default branch is used, not a hard-coded main", () => {
  assert.equal(baseRefFor("git@example.com:acme/notes.git", "trunk"), "refs/remotes/origin/trunk");
});

test("a local mirror with no remote bases new work on its own branch", () => {
  assert.equal(baseRefFor(null, "main"), "refs/heads/main");
  assert.equal(baseRefFor("", "main"), "refs/heads/main");
  assert.equal(baseRefFor(undefined, "main"), "refs/heads/main");
});
