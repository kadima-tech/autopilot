import assert from "node:assert/strict";
import test from "node:test";
import { MAX_CAPTURE_NOTE } from "@autopilot/contracts";
import { automaticCaption, captureFailureNote, capturePlan } from "./run-capture";

test("a project names the capture command and its fixture/render fallback", () => {
  const plan = capturePlan(
    {
      capture: "pnpm native -- --capture {out} --screen {route}",
      captureFallback: "cargo run -p autopilot-chat --example transcript -- --capture {out}",
      captureSurface: "Workstream activity",
      captureRoute: "workstream",
    },
    ["apps/native/chat/src/widgets/images.rs"],
  );
  assert.equal(plan.surface, "Workstream activity");
  assert.equal(plan.route, "workstream");
  assert.deepEqual(plan.attempts.map((attempt) => attempt.label), ["project capture command", "fixture/render fallback"]);
});

test("a project without a capture command still gets an honest plan and reason", () => {
  const plan = capturePlan({}, ["src/components/Button.tsx"]);
  assert.deepEqual(plan.attempts, []);
  assert.equal(plan.surface, "the surface changed in src/components");
  const note = captureFailureNote([], false);
  assert.match(note, /no capture command/);
  assert.match(note, /No fixture\/render fallback/);
  assert.ok(note.length <= MAX_CAPTURE_NOTE);
});

test("failures name each attempted path and the real error", () => {
  const note = captureFailureNote(
    ["project capture command: Could not start native: no display", "fixture/render fallback: the screenshot is blank"],
    true,
  );
  assert.match(note, /no display/);
  assert.match(note, /fixture\/render fallback: the screenshot is blank/);
});

test("an automatic caption states the surface, viewport and path used", () => {
  assert.equal(
    automaticCaption({ surface: "Workstream activity", width: 900, height: 1200, path: "project capture command" }),
    "Workstream activity · 900×1200 · project capture command",
  );
});
