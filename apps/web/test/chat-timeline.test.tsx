import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ChatEntry, StoredEvent } from "@autopilot/contracts";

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
const { chatEntriesFromWorkstreamEvents } = await import("@autopilot/contracts");
const { firstTaskPromptSeq, taskPromptText } = await import("../src/chat/timeline");
const { anchoredScrollTop, isPinnedToBottom, reachedTop, useStickyScroll } = await import(
  "../src/chat/useStickyScroll"
);
const { ChatTimeline } = await import("../src/chat/ChatTimeline");
const { ActivityGroupRow } = await import("../src/chat/entries/ActivityGroup");
const { engineeringWidgets } = await import("../src/chat/widgets/sets");
const { INERT_WIDGET_CTX } = await import("../src/chat/widgets/registry");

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

const activities = (entries: ChatEntry[]) => entries.flatMap((entry) => (entry.activity ? [entry.activity] : []));

test("the projection folds work into bursts that messages end", () => {
  const entries = chatEntriesFromWorkstreamEvents([
    event(1, "user.message", { text: "go" }),
    event(2, "tool.call", { name: "ls" }),
    event(3, "file.changed", { path: "a.ts" }),
    event(4, "agent.message", { text: "halfway" }),
    event(5, "git.commit", { sha: "abcdef1234", subject: "x" }),
  ]);

  assert.deepEqual(
    entries.map((entry) => (entry.activity ? `group:${entry.activity.entries.length}` : entry.eventType)),
    ["user.message", "group:2", "agent.message", "group:1"],
  );
  assert.equal(entries[1]?.key, "activity:run_1:2", "a burst is keyed by its first event");
  assert.ok(activities(entries).every((activity) => !activity.live));
});

test("only the trailing burst is live while the run streams", () => {
  const live = activities(
    chatEntriesFromWorkstreamEvents([event(1, "tool.call"), event(2, "agent.message", { text: "x" }), event(3, "tool.call")], {
      live: true,
    }),
  ).map((activity) => activity.live);
  assert.deepEqual(live, [false, true]);

  const endedByMessage = activities(chatEntriesFromWorkstreamEvents([event(1, "tool.call"), event(2, "agent.message")], { live: true }));
  assert.equal(endedByMessage[0]?.live, false);
});

test("a burst counts a thinking stream once, dedupes files and names its latest action", () => {
  const [burst] = activities(
    chatEntriesFromWorkstreamEvents([
      event(1, "agent.thinking", { text: "a" }),
      event(2, "agent.thinking", { text: "b" }),
      event(3, "file.changed", { path: "a.ts" }),
      event(4, "file.changed", { path: "a.ts" }),
      event(5, "git.commit", { sha: "abc", subject: "s" }),
      event(6, "test.result", { name: "unit", status: "passed" }),
      event(7, "tool.call", { name: "rg", output: "a\nb", ok: false }),
    ]),
  );
  assert.equal(burst?.events, 6);
  assert.equal(burst?.summary, "6 actions · 1 file · 1 commit · 1 test passed");
  assert.equal(burst?.latest, "Failed rg · 2 lines");
  assert.equal(burst?.duration, "6s");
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
  const entries = chatEntriesFromWorkstreamEvents([
    event(1, "task.created", { objective: "Ship the timeline", title: "T", risk: "low" }),
    event(2, "tool.call", { name: "ls", ok: true }),
  ]);
  const props = {
    surface: "workstream" as const,
    entries,
    emptyState: createElement("div", { className: "hint" }, "Waiting for the first event…"),
    hiddenCount: 0,
    hasOlder: true,
    loadingOlder: false,
    onRevealEarlier: () => {},
    expanded: new Set<string>(),
    onToggle: () => {},
    registry: engineeringWidgets,
    ctx: INERT_WIDGET_CTX,
  };

  const html = renderToStaticMarkup(createElement(ChatTimeline, props));
  assert.match(html, /Load earlier activity/);
  assert.match(html, /msg user-msg/);
  assert.match(html, /Ship the timeline/);
  assert.match(html, /activity-group/);
  assert.equal(html.includes("activity-rows"), false, "a finished burst starts collapsed");

  const expanded = renderToStaticMarkup(
    createElement(ChatTimeline, { ...props, hiddenCount: 450, expanded: new Set(["activity:run_1:2"]) }),
  );
  assert.match(expanded, /Show 300 earlier/);
  assert.match(expanded, /activity-rows/);

  const empty = renderToStaticMarkup(createElement(ChatTimeline, { ...props, entries: [], hasOlder: false }));
  assert.match(empty, /Waiting for the first event/);
  assert.equal(empty.includes("timeline-older"), false);
});

test("a live activity timer advances without re-rendering the row, and a finished one stays put", async (t) => {
  const base = Date.parse("2026-11-11T10:05:54.000Z");
  t.mock.timers.enable({ apis: ["setInterval", "Date"], now: base });
  const live: ChatEntry = {
    key: "activity:run_1:1", seq: 1, turnId: "run_1",
    createdAt: new Date(base - 5000).toISOString(),
    role: "agent", kind: "activity",
    activity: { label: "Bash", events: 1, latest: "Bash", summary: "1 action", live: true, duration: "5s", entries: [] },
  };
  const props = { open: true, onToggle: () => {}, registry: engineeringWidgets, ctx: INERT_WIDGET_CTX };
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  await act(async () => root.render(createElement(ActivityGroupRow, { ...props, entry: live })));
  assert.match(container.textContent ?? "", /5s/);

  await act(async () => t.mock.timers.tick(1000));
  assert.match(container.textContent ?? "", /6s/, "a live burst advances while no event arrives");

  const finished: ChatEntry = {
    ...live,
    activity: { ...live.activity!, live: false, duration: "42s" },
  };
  await act(async () => root.render(createElement(ActivityGroupRow, { ...props, entry: finished })));
  await act(async () => t.mock.timers.tick(5000));
  assert.match(container.textContent ?? "", /42s/, "a finished burst keeps its stored value");
  assert.doesNotMatch(container.textContent ?? "", /47s/);
  await act(async () => root.unmount());
  container.remove();
});
