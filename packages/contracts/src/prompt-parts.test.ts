import assert from "node:assert/strict";
import test from "node:test";
import { A2UI_PROMPT, composePrompt, IMAGE_TOOL_PROMPT, type PromptPartId } from "./prompt-parts";
import { leaseChat } from "./worker-protocol";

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

test("agents in a conversation the chat renders are told how to draw A2UI, on every harness channel", () => {
  for (const surface of ["workstream", "planning", "breakout", "canvas", "supervisor"] as const) {
    const chat = leaseChat(surface);
    assert.ok(chat.promptParts.includes("ui.a2ui"), surface);
    const prompt = composePrompt(chat.promptParts, { task: { title: "T", objective: "O" } });
    // Claude reads `system`; single-channel harnesses read `combined`.
    assert.ok(prompt.system.endsWith(A2UI_PROMPT), `${surface} system`);
    assert.ok(prompt.combined.includes(A2UI_PROMPT), `${surface} combined`);
    assert.ok(!prompt.task.includes(A2UI_PROMPT), `${surface} task does not repeat it`);
  }
  // A conflict-fix run keeps it.
  assert.ok(leaseChat("workstream", { conflictFix: true }).promptParts.includes("ui.a2ui"));
});

test("agents get no A2UI instructions where A2UI is unavailable", () => {
  const surfaces: Array<[string, PromptPartId[]]> = [
    ["design", leaseChat("design").promptParts],
    ["voice", leaseChat("supervisor", { voice: true }).promptParts],
    ["review", ["role.review"]],
    ["discovery", ["role.discovery"]],
  ];
  for (const [name, parts] of surfaces) {
    assert.ok(!parts.includes("ui.a2ui"), name);
    const prompt = composePrompt(parts, { task: { title: "T", objective: "O" } });
    assert.ok(!prompt.combined.includes("A2UI"), name);
  }
});
