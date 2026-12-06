import assert from "node:assert/strict";
import test from "node:test";
import { projectNoteTitle, refinementBreakoutTitle } from "./project-notes";

test("an untitled note is titled from the first readable line of its body", () => {
  assert.equal(projectNoteTitle("  Kept  ", "Body"), "Kept");
  assert.equal(projectNoteTitle("", "\n\n## Checkout *retry*\nMore detail"), "Checkout retry");
  assert.equal(projectNoteTitle("", "- [ ] Ask [design](https://x.test) about it"), "Ask design about it");
  assert.equal(projectNoteTitle("", "```\ncode only\n```\n---\nReal idea"), "Real idea");
  assert.equal(projectNoteTitle("", "   "), "Untitled note");
  const long = projectNoteTitle("", `${"word ".repeat(40)}end`);
  assert.ok(long.length <= 80, long);
  assert.match(long, /^word( word)*…$/);
});

test("a refinement breakout is named after its first note, titled or not", () => {
  assert.equal(refinementBreakoutTitle([{ title: "Checkout retry" }]), "Refine: Checkout retry");
  assert.equal(
    refinementBreakoutTitle([{ title: "", body: "Dark mode\nlater" }, { title: "B" }, { title: "C" }]),
    "Refine: Dark mode +2 more",
  );
});
