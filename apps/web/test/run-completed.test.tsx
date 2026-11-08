import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { StoredEvent } from "@autopilot/contracts";
import { RunCompletedEvent, runDiffstatLabel, runsWithAgentAnswer } from "../src/components/RunCompleted";

const answer = "Implemented per-instance harness display, subscription plans, and usage allowances.";
const truncatedSummary = `${answer.slice(0, 62)} (commit 25fde59, 154 tool calls)`;
const diffstat = { files: 15, additions: 220, deletions: 41 };

function event(type: string, payload: Record<string, unknown>, runId: string | null = "run_1"): StoredEvent {
  return {
    seq: 1,
    workstreamId: "ws_1",
    runId,
    type,
    payload,
    actorId: "worker",
    createdAt: "2026-11-08T15:43:45.000Z",
  };
}

test("a completed run does not repeat the answer it already streamed", () => {
  const events = [
    event("agent.message", { text: answer }),
    event("run.completed", { summary: truncatedSummary, diffstat }),
  ];
  const answered = runsWithAgentAnswer(events);
  assert.equal(answered.has("run_1"), true);

  const html = renderToStaticMarkup(createElement(RunCompletedEvent, { event: events[1]!, hasAnswer: true }));

  assert.match(html, /Run completed/);
  assert.match(html, /15 files, \+220 −41/);
  assert.equal(html.includes("Implemented per-instance"), false);
});

test("a run without a streamed answer still shows its summary", () => {
  const completed = event("run.completed", { summary: truncatedSummary, diffstat });
  const html = renderToStaticMarkup(createElement(RunCompletedEvent, { event: completed, hasAnswer: false }));

  assert.match(html, /Implemented per-instance harness display/);
  assert.match(html, /15 files, \+220 −41/);
});

test("only the run that answered is marked as duplicated", () => {
  const answered = runsWithAgentAnswer([
    event("agent.message", { text: answer }, "run_1"),
    event("agent.message", { text: "   " }, "run_2"),
    event("agent.message", { text: "another answer" }, "run_3"),
    event("run.completed", { summary: answer }, "run_1"),
  ]);

  assert.deepEqual([...answered].sort(), ["run_1", "run_3"]);
});

test("a malformed diffstat is omitted instead of rendering NaN", () => {
  assert.equal(runDiffstatLabel(undefined), null);
  assert.equal(runDiffstatLabel({ files: 1, additions: 2 }), null);
  assert.equal(runDiffstatLabel({ files: 1, additions: 2, deletions: 3 }), "1 file, +2 −3");
});

const images = [
  { id: "att_before", name: "before.png", mimeType: "image/png", size: 100, caption: "before" },
  { id: "att_after", name: "after.png", mimeType: "image/png", size: 120, caption: "after" },
];

test("a completed run renders the screenshots it published", () => {
  const completed = event("run.completed", { summary: "Done", diffstat, images });
  const html = renderToStaticMarkup(createElement(RunCompletedEvent, { event: completed, hasAnswer: false }));

  assert.match(html, /2 screenshots/);
  assert.match(html, /\/api\/attachments\/att_before/);
  assert.match(html, /\/api\/attachments\/att_after/);
  assert.match(html, /<figcaption>before<\/figcaption>/);
});

test("a completed run that streamed its answer still shows the screenshots", () => {
  const completed = event("run.completed", { summary: truncatedSummary, diffstat, images: [images[0]!] });
  const html = renderToStaticMarkup(createElement(RunCompletedEvent, { event: completed, hasAnswer: true }));

  assert.match(html, /Run completed/);
  assert.match(html, /1 screenshot/);
  assert.match(html, /\/api\/attachments\/att_before/);
});

test("malformed screenshot references are ignored", () => {
  const completed = event("run.completed", {
    summary: "Done",
    images: [{ id: "att_missing_mime" }, null],
  });
  const html = renderToStaticMarkup(createElement(RunCompletedEvent, { event: completed, hasAnswer: false }));

  assert.equal(html.includes("image-gallery"), false);
  assert.equal(html.includes("screenshot"), false);
});
