import assert from "node:assert/strict";
import test from "node:test";
import { IMAGE_TOOL_PROMPT } from "./prompt-parts";

test("the screenshot rule asks for a render that does not depend on the screen", () => {
  assert.match(IMAGE_TOOL_PROMPT, /usually has its screen locked or asleep, and may have no display at all/);
  assert.match(IMAGE_TOOL_PROMPT, /Never grab the physical screen \(screencapture/);
  assert.match(IMAGE_TOOL_PROMPT, /finding or building one for this project's UI stack is part of the work/);
  assert.match(IMAGE_TOOL_PROMPT, /commit it with your change/);
  assert.match(IMAGE_TOOL_PROMPT, /A blank image .* is a failed capture to fix, not evidence/);
});

test("the screenshot rule names each kind of stack and no one project", () => {
  for (const stack of ["headless browser", "simulator's or emulator's", "render-to-image", "virtual framebuffer"]) {
    assert.ok(IMAGE_TOOL_PROMPT.includes(stack), stack);
  }
  // The platform prompt serves every project: nothing of this repository's own capture belongs in it.
  for (const own of ["--capture", "pnpm native", "cargo ", "GPUI", "autopilot-ui", "Metal"]) {
    assert.ok(!IMAGE_TOOL_PROMPT.includes(own), own);
  }
});

test("unavailable is a dead end that says what was tried", () => {
  assert.match(IMAGE_TOOL_PROMPT, /only at a genuine dead end/);
  assert.match(IMAGE_TOOL_PROMPT, /autopilot image unavailable --reason "What was tried, how it failed, and what the stack lacks"/);
});
