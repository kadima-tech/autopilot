import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { StoredEvent } from "@autopilot/contracts";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { renderToStaticMarkup } = await import("react-dom/server");
const {
  activityCount,
  condenseActivity,
  firstTaskPromptSeq,
  formatDuration,
  groupTimeline,
  summarizeActivity,
  taskPromptText,
} = await import("../src/chat/timeline");
const { anchoredScrollTop, isPinnedToBottom, reachedTop, useStickyScroll } = await import(
  "../src/chat/useStickyScroll"
);
const { ChatTimeline } = await import("../src/chat/ChatTimeline");
const { latestActivity } = await import("../src/chat/entries/ActivityGroup");

function event(
  seq: number,
  type: string,
  payload: Record<string, unknown> = {},
  overrides: Partial<StoredEvent> = {},
): StoredEvent {
  return {
    seq,
    workstreamId: "ws_1",
    runId: "run_1",
    type,
    payload,
    actorId: "agent",
    createdAt: `2026-11-08T15:00:${String(seq).padStart(2, "0")}.000Z`,
    ...overrides,
  };
}

test("groupTimeline folds consecutive thinking of one run and splits across runs", () => {
  const items = groupTimeline([
    event(1, "agent.thinking", { text: "a" }),
    event(2, "agent.thinking", { text: "b" }),
    event(3, "agent.thinking", { text: "c" }, { runId: "run_2" }),
    event(4, "agent.message", { text: "done" }),
    event(5, "agent.thinking", { text: "d" }, { runId: "run_2" }),
  ]);

  assert.deepEqual(
    items.map((item) => (item.kind === "thinking" ? item.events.map((e) => e.seq) : item.event.seq)),
    [[1, 2], [3], 4, [5]],
  );
});

test("condenseActivity folds work into bursts that messages end", () => {
  const items = condenseActivity(
    [
      event(1, "user.message", { text: "go" }),
      event(2, "tool.call", { name: "ls" }),
      event(3, "file.changed", { path: "a.ts" }),
      event(4, "agent.message", { text: "halfway" }),
      event(5, "git.commit", { sha: "abcdef1234", subject: "x" }),
    ],
    false,
  );

  assert.deepEqual(
    items.map((item) => (item.kind === "group" ? `group:${item.events.length}` : item.event.type)),
    ["user.message", "group:2", "agent.message", "group:1"],
  );
  const groups = items.filter((item) => item.kind === "group");
  assert.equal(groups[0]?.kind === "group" && groups[0].id, "activity:run_1:2");
  assert.ok(groups.every((group) => group.kind === "group" && !group.live));
});

test("only the trailing burst is live while the run streams", () => {
  const items = condenseActivity(
    [event(1, "tool.call"), event(2, "agent.message", { text: "x" }), event(3, "tool.call")],
    true,
  );
  const live = items.flatMap((item) => (item.kind === "group" ? [item.live] : []));
  assert.deepEqual(live, [false, true]);

  const endedByMessage = condenseActivity([event(1, "tool.call"), event(2, "agent.message")], true);
  assert.equal(endedByMessage[0]?.kind === "group" && endedByMessage[0].live, false);
});

test("activity counting treats a thinking stream as one action and dedupes files", () => {
  const events = [
    event(1, "agent.thinking", { text: "a" }),
    event(2, "agent.thinking", { text: "b" }),
    event(3, "file.changed", { path: "a.ts" }),
    event(4, "file.changed", { path: "a.ts" }),
    event(5, "git.commit", { sha: "abc", subject: "s" }),
    event(6, "test.result", { name: "unit", status: "passed" }),
    event(7, "test.result", { name: "e2e", status: "failed" }),
  ];

  assert.equal(activityCount(events), 6);
  assert.equal(summarizeActivity(events), "6 actions · 1 file · 1 commit · 2 tests, 1 failed");
  assert.equal(summarizeActivity([event(1, "tool.call")]), "1 action");
  assert.equal(
    summarizeActivity([event(1, "test.result", { status: "passed" })]),
    "1 action · 1 test passed",
  );
});

test("latestActivity names the thing happening now", () => {
  assert.equal(latestActivity(event(1, "tool.call", { name: "rg", output: "a\nb", ok: false })), "Failed rg · 2 lines");
  assert.equal(latestActivity(event(1, "git.commit", { sha: "abcdef1234", subject: "Fix" })), "Committed abcdef1 · Fix");
  assert.equal(latestActivity(event(1, "file.changed", { path: "a.ts", additions: 2 })), "a.ts +2 −0");
  assert.equal(latestActivity(event(1, "run.progress", {})), "Working");
});

test("formatDuration is compact and empty for zero or invalid spans", () => {
  assert.equal(formatDuration("2026-11-08T15:00:00Z", "2026-11-08T15:00:00Z"), "");
  assert.equal(formatDuration("nope", "2026-11-08T15:00:00Z"), "");
  assert.equal(formatDuration("2026-11-08T15:00:00Z", "2026-11-08T15:00:42Z"), "42s");
  assert.equal(formatDuration("2026-11-08T15:00:00Z", "2026-11-08T15:02:00Z"), "2m");
  assert.equal(formatDuration("2026-11-08T15:00:00Z", "2026-11-08T15:02:05Z"), "2m 5s");
  assert.equal(formatDuration("2026-11-08T15:00:00Z", "2026-11-08T16:03:00Z"), "1h 3m");
});

test("the opening task is the prompt unless a user message came first", () => {
  const task = event(2, "task.created", { objective: "Do it", title: "T" });
  assert.equal(firstTaskPromptSeq([event(1, "workstream.created"), task]), 2);
  assert.equal(firstTaskPromptSeq([event(1, "user.message", { text: "hi" }), task]), null);
  assert.equal(firstTaskPromptSeq([event(1, "workstream.created")]), null);
  assert.equal(taskPromptText({ objective: "  ", title: "Title" }), "Title");
});

test("sticky scroll geometry: pinned near the bottom, older rows near the top", () => {
  assert.equal(isPinnedToBottom({ scrollTop: 952, scrollHeight: 1500, clientHeight: 500 }), true);
  assert.equal(isPinnedToBottom({ scrollTop: 951, scrollHeight: 1500, clientHeight: 500 }), false);
  assert.equal(reachedTop({ scrollTop: 64, scrollHeight: 1500, clientHeight: 500 }), true);
  assert.equal(reachedTop({ scrollTop: 65, scrollHeight: 1500, clientHeight: 500 }), false);
  // No scrollbar: only the explicit button loads older rows.
  assert.equal(reachedTop({ scrollTop: 0, scrollHeight: 501, clientHeight: 500 }), false);
  assert.equal(anchoredScrollTop({ top: 10, height: 1000 }, 1600), 610);
  assert.equal(anchoredScrollTop({ top: 10, height: 1000 }, 900), 10);
});

type Sticky = ReturnType<typeof useStickyScroll>;

test("useStickyScroll follows new rows only while pinned and restores an anchor after a prepend", async () => {
  let sticky: Sticky | null = null;
  let height = 1000;
  function Probe({ version, size }: { version: number; size: number }) {
    sticky = useStickyScroll({ active: true, resetKey: "ws_1", version, contentSize: size });
    return createElement("div", {
      ref: (node: HTMLDivElement | null) => {
        if (node) Object.defineProperty(node, "scrollHeight", { configurable: true, get: () => height });
        sticky!.scrollRef.current = node;
      },
    });
  }

  const container = document.createElement("div");
  const root = createRoot(container);
  await act(async () => root.render(createElement(Probe, { version: 0, size: 0 })));
  const node = container.firstElementChild as HTMLDivElement;
  Object.defineProperty(node, "clientHeight", { configurable: true, get: () => 400 });
  assert.equal(node.scrollTop, 1000, "starts at the newest row");

  node.scrollTop = 0;
  await act(async () => root.render(createElement(Probe, { version: 1, size: 5 })));
  assert.equal(node.scrollTop, 1000, "the first page lands at the bottom");

  // Scrolled up to read: new rows must not move the viewport.
  node.scrollTop = 100;
  assert.equal(sticky!.trackScroll({ currentTarget: node } as never), false);
  height = 1200;
  await act(async () => root.render(createElement(Probe, { version: 1, size: 6 })));
  assert.equal(node.scrollTop, 100);

  // A prepended page keeps the same rows under the reader.
  node.scrollTop = 30;
  assert.equal(sticky!.trackScroll({ currentTarget: node } as never), true);
  sticky!.anchorBeforePrepend();
  height = 1700;
  await act(async () => root.render(createElement(Probe, { version: 2, size: 16 })));
  assert.equal(node.scrollTop, 530);

  // Back at the bottom it follows again.
  node.scrollTop = 1300;
  sticky!.trackScroll({ currentTarget: node } as never);
  height = 1900;
  await act(async () => root.render(createElement(Probe, { version: 2, size: 17 })));
  assert.equal(node.scrollTop, 1900);

  await act(async () => root.unmount());
});

test("ChatTimeline renders the earlier button, prompt and groups from props alone", () => {
  const timeline = condenseActivity(
    [
      event(1, "task.created", { objective: "Ship the timeline", title: "T", risk: "low" }),
      event(2, "tool.call", { name: "ls", ok: true }),
    ],
    false,
  );
  const props = {
    items: timeline,
    empty: false,
    hiddenCount: 0,
    hasOlder: true,
    loadingOlder: false,
    onRevealEarlier: () => {},
    promptSeq: 1,
    answeredRuns: new Set<string>(),
    expandedGroups: new Set<string>(),
    onToggleGroup: () => {},
  };

  const html = renderToStaticMarkup(createElement(ChatTimeline, props));
  assert.match(html, /Load earlier activity/);
  assert.match(html, /msg user-msg/);
  assert.match(html, /Ship the timeline/);
  assert.match(html, /activity-group/);
  assert.equal(html.includes("activity-rows"), false, "a finished burst starts collapsed");

  const expanded = renderToStaticMarkup(
    createElement(ChatTimeline, { ...props, hiddenCount: 450, expandedGroups: new Set(["activity:run_1:2"]) }),
  );
  assert.match(expanded, /Show 300 earlier/);
  assert.match(expanded, /activity-rows/);

  const empty = renderToStaticMarkup(createElement(ChatTimeline, { ...props, items: [], empty: true, hasOlder: false }));
  assert.match(empty, /Waiting for the first event/);
  assert.equal(empty.includes("timeline-older"), false);
});
