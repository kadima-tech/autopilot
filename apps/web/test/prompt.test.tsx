import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { StoredEvent } from "@autopilot/contracts";
import { TimelineRow, firstTaskPromptSeq } from "../src/components/DetailPane";

function event(type: string, payload: Record<string, unknown>, seq = 1): StoredEvent {
  return {
    seq,
    workstreamId: "ws_1",
    runId: "run_1",
    type,
    payload,
    actorId: "user",
    createdAt: "2026-11-08T15:43:45.000Z",
  };
}

test("a user message is a right-aligned bubble, not a status line", () => {
  const html = renderToStaticMarkup(
    createElement(TimelineRow, { event: event("user.message", { text: "Please add pagination." }) }),
  );

  assert.match(html, /tl-item tl-item-user/);
  assert.match(html, /msg user-msg/);
  assert.match(html, /Please add pagination\./);
  assert.equal(html.includes("chat-badge"), false);
});

test("the first task objective renders as the opening user prompt", () => {
  const task = event("task.created", {
    taskId: "task_1",
    title: "Pagination",
    objective: "Page the events feed without losing tied timestamps.",
    risk: "low",
  });

  assert.equal(firstTaskPromptSeq([task]), task.seq);

  const html = renderToStaticMarkup(createElement(TimelineRow, { event: task, asPrompt: true }));

  assert.match(html, /msg user-msg/);
  assert.match(html, /Page the events feed without losing tied timestamps\./);
  assert.equal(html.includes("Task created"), false);
});

test("a follow-up task keeps its compact status line", () => {
  const followUp = event(
    "task.created",
    { taskId: "task_2", title: "Add tests", objective: "Add tests", risk: "low" },
    9,
  );

  const html = renderToStaticMarkup(createElement(TimelineRow, { event: followUp }));

  assert.match(html, /Task created/);
  assert.equal(html.includes("user-msg"), false);
});

test("only the earliest task becomes the opening prompt", () => {
  const events = [
    event("workstream.created", { branch: "agent/x" }, 1),
    event("task.created", { taskId: "task_1", title: "First", objective: "First objective" }, 2),
    event("task.created", { taskId: "task_2", title: "Second", objective: "Second objective" }, 3),
  ];

  assert.equal(firstTaskPromptSeq(events), 2);
  assert.equal(firstTaskPromptSeq([]), null);
});

test("a task created after a user message is not repeated as the opening prompt", () => {
  // An imported transcript already renders its prompts as user messages; the
  // first Autopilot follow-up also records a task, but its text is the message.
  const events = [
    event("workstream.imported", { branch: "agent/imported" }, 1),
    event("user.message", { text: "Continue the imported work." }, 2),
    event("task.created", { taskId: "task_follow", title: "Continue", objective: "Continue the imported work." }, 3),
  ];

  assert.equal(firstTaskPromptSeq(events), null);
});
