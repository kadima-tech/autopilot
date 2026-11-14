import assert from "node:assert/strict";
import test from "node:test";
import { isVisualPath, parseVisualEvidence, visualEvidenceFor } from "./visual-evidence";

test("paths that render or style the interface are visual", () => {
  for (const path of [
    "src/components/Button.ts",
    "apps/web/src/App.tsx",
    "styles/site.scss",
    "public/logo.svg",
    "apps/native/ui/src/theme.rs",
    "apps/native/chat/src/widgets/images.rs",
    "src/pages/index.astro",
    "templates/email.html",
  ]) {
    assert.equal(isVisualPath(path), true, path);
  }
});

test("documentation, tests, lockfiles and backend code are not visual", () => {
  for (const path of [
    "README.md",
    "docs/ui/overview.md",
    "src/components/Button.test.tsx",
    "src/components/__tests__/Button.tsx",
    "src/components/Button.stories.tsx",
    "pnpm-lock.yaml",
    "apps/api/src/domain/commands.ts",
    "packages/contracts/src/index.ts",
    "apps/native/shared/src/pm_report.rs",
    ".github/workflows/ci.yml",
    "",
  ]) {
    assert.equal(isVisualPath(path), false, path);
  }
});

test("a visual change with a screenshot is attached evidence", () => {
  const evidence = visualEvidenceFor({ changedPaths: ["src/components/Nav.tsx", "src/api.ts"], images: 2 });
  assert.equal(evidence.status, "attached");
  assert.equal(evidence.visual, true);
  assert.deepEqual(evidence.visualPaths, ["src/components/Nav.tsx"]);
  assert.equal(evidence.text, "Visual change: 2 screenshots of the result attached.");
});

test("a visual change without a screenshot is missing evidence, with the agent's reason", () => {
  const evidence = visualEvidenceFor({
    changedPaths: ["src/styles/app.css"],
    images: 0,
    captureNote: "  The app needs a database that is not available here.  ",
  });
  assert.equal(evidence.status, "missing");
  assert.equal(evidence.visual, true);
  assert.equal(evidence.captureNote, "The app needs a database that is not available here.");
  assert.equal(
    evidence.text,
    "Visual evidence missing: this change affects a user-visible surface, but no screenshot was captured (The app needs a database that is not available here).",
  );
  assert.equal(
    visualEvidenceFor({ changedPaths: ["src/App.tsx"], images: 0 }).text,
    "Visual evidence missing: this change affects a user-visible surface, but no screenshot was captured.",
  );
});

test("a non-visual change expects nothing and says so", () => {
  const evidence = visualEvidenceFor({ changedPaths: ["apps/api/src/server.ts", "README.md"], images: 0, captureNote: "ignored" });
  assert.deepEqual(evidence, {
    status: "not_visual",
    visual: false,
    visualPaths: [],
    images: 0,
    captureNote: "",
    text: "Not a visual change, so no screenshot was expected.",
  });
});

test("a screenshot the agent attached counts as visual even when the paths look backend-only", () => {
  const evidence = visualEvidenceFor({ changedPaths: ["apps/native/engineering/src/planning/board/card.rs"], images: 1 });
  assert.equal(evidence.status, "attached");
  assert.deepEqual(evidence.visualPaths, []);
});

test("a run with no changes attaches nothing", () => {
  const evidence = visualEvidenceFor({ changedPaths: [], images: 3 });
  assert.equal(evidence.status, "no_changes");
  assert.equal(evidence.images, 0);
});

test("a recorded decision parses back, and junk is rejected", () => {
  const evidence = visualEvidenceFor({ changedPaths: ["src/App.vue"], images: 1 });
  assert.deepEqual(parseVisualEvidence(JSON.parse(JSON.stringify(evidence))), evidence);
  assert.equal(parseVisualEvidence({ status: "maybe" }), null);
  assert.equal(parseVisualEvidence(undefined), null);
});
