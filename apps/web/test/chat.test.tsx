process.env.TZ = "UTC";

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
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
const { chatEntriesFromWorkstreamEvents } = await import("@autopilot/contracts");
const { Chat } = await import("../src/chat/Chat");
const { ChatTimeline } = await import("../src/chat/ChatTimeline");
const { WORKSTREAM_CHAT } = await import("../src/chat/spec");
const { reuseEntries } = await import("../src/chat/stableEntries");
const { useWorkstreamChat, withSystemPayloads } = await import("../src/chat/sources/useWorkstreamChat");
const { engineeringWidgets } = await import("../src/chat/widgets/sets");
const { INERT_WIDGET_CTX } = await import("../src/chat/widgets/registry");
const { eventLog } = await import("../src/lib/store");
const { PARITY_EVENTS } = await import("./fixtures/workstream-parity");

type Source = import("../src/chat/source").ChatSource;
type WidgetRegistry = import("../src/chat/widgets/registry").WidgetRegistry;

function fixture(name: string) {
  return readFileSync(new URL(`./fixtures/${name}`, import.meta.url), "utf8").trimEnd();
}

function project(events: StoredEvent[], live: boolean) {
  return withSystemPayloads(chatEntriesFromWorkstreamEvents(events, { live }), events);
}

// The fixtures are main's Activity tab markup (ChatTimeline over condenseActivity
// and TimelineRow) for the same events, captured before the switch to entries.
for (const live of [false, true]) {
  for (const open of [false, true]) {
    const name = `workstream-timeline${live ? ".live" : ""}${open ? ".open" : ""}.html`;
    test(`the workstream timeline renders main's markup (${name})`, (t) => {
      // Freeze the live clock at the live burst's last event so its rendered
      // span is deterministic; the ticking itself is tested separately.
      t.mock.timers.enable({ apis: ["Date"], now: Date.parse("2026-11-09T12:00:54.000Z") });
      const entries = project(PARITY_EVENTS, live);
      const expanded = new Set(entries.filter((entry) => entry.kind === "activity").map((entry) => entry.key));
      const html = renderToStaticMarkup(
        createElement(ChatTimeline, {
          surface: "workstream",
          entries,
          hiddenCount: 0,
          hasOlder: true,
          loadingOlder: false,
          onRevealEarlier: () => {},
          expanded: open ? expanded : new Set<string>(),
          onToggle: () => {},
          registry: engineeringWidgets,
          ctx: INERT_WIDGET_CTX,
        }),
      );
      assert.equal(html, fixture(name));
    });
  }
}

function staticSource(entries: ReturnType<typeof project>, overrides: Partial<Source> = {}): Source {
  return {
    view: { entries, turn: null, hasOlder: false, loading: false, loadingOlder: false, error: null, version: 0 },
    send: async () => ({ ok: true }),
    decide: () => undefined,
    loadOlder: () => null,
    ...overrides,
  };
}

test("Chat puts header, transcript and composer in the surface's own layout", () => {
  const html = renderToStaticMarkup(
    createElement(Chat, {
      source: staticSource(project(PARITY_EVENTS.slice(0, 3), false)),
      spec: WORKSTREAM_CHAT,
      widgets: engineeringWidgets,
      resetKey: "ws",
      scroll: { className: "detail-body" },
      header: createElement("div", { className: "banner" }, "Pinned"),
      footer: createElement("div", { className: "footer-note" }, "After"),
      composer: { ariaLabel: "Message the agent" },
    }),
  );
  assert.match(html, /^<div class="detail-body"><div class="banner">Pinned<\/div><div class="timeline">/);
  assert.match(html, /<div class="footer-note">After<\/div><\/div><div class="chat-composer/);
  assert.match(html, /aria-label="Message the agent"/);

  const otherTab = renderToStaticMarkup(
    createElement(Chat, {
      source: staticSource(project(PARITY_EVENTS, false)),
      spec: WORKSTREAM_CHAT,
      widgets: engineeringWidgets,
      resetKey: "ws",
      body: createElement("p", null, "Diff"),
      composer: null,
    }),
  );
  assert.equal(otherTab, "<div><p>Diff</p></div>", "another tab replaces the transcript; no composer when read-only");

  const empty = renderToStaticMarkup(
    createElement(Chat, {
      source: staticSource([]),
      spec: WORKSTREAM_CHAT,
      widgets: engineeringWidgets,
      resetKey: "ws",
      emptyState: createElement("div", { className: "hint" }, "Waiting for the first event…"),
      composer: null,
    }),
  );
  assert.match(empty, /<div class="timeline"><div class="hint">Waiting for the first event…<\/div><\/div>/);
});

test("unchanged entries keep their identity when a new event is projected", () => {
  const before = project(PARITY_EVENTS.slice(0, 20), true);
  const same = reuseEntries(before, project(PARITY_EVENTS.slice(0, 20), true));
  assert.equal(same, before, "an identical projection reuses the previous array");

  const next = reuseEntries(before, project(PARITY_EVENTS.slice(0, 21), true));
  const changed = next.filter((entry, index) => entry !== before[index]);
  assert.ok(changed.length <= 2, `only the touched entries are new (got ${changed.map((entry) => entry.key).join(", ")})`);
  for (const entry of next) {
    const previous = before.find((item) => item.key === entry.key);
    if (previous?.activity && entry.activity && previous !== entry) {
      const kept = entry.activity.entries.filter((item) => previous.activity!.entries.includes(item));
      assert.equal(kept.length, previous.activity.entries.length, "a grown burst keeps its earlier rows");
    }
  }
});

const originalFetch = globalThis.fetch;
function mockFetch(routes: (url: string, init?: RequestInit) => unknown) {
  const calls: Array<{ url: string; body: any }> = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    calls.push({ url, body: init?.body ? JSON.parse(String(init.body)) : null });
    const body = routes(url, init);
    if (body instanceof Error) throw body;
    return new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
  }) as typeof fetch;
  return calls;
}

async function settle(ms = 0) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms));
  });
}

let workstream = "ws_live";
function wsEvent(seq: number, type: string, payload: Record<string, unknown> = {}, runId: string | null = "run_live"): StoredEvent {
  return { seq, workstreamId: workstream, runId, type, payload, actorId: "agent", createdAt: new Date(Date.UTC(2026, 10, 11, 9, 0, 0, seq)).toISOString() };
}

let statusRenders = 0;
const countingWidgets: WidgetRegistry = {
  ...engineeringWidgets,
  "run.status": (props) => {
    statusRenders += 1;
    return engineeringWidgets["run.status"]!(props);
  },
};

test("a streamed event renders only the rows it touched", async (t) => {
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  // Twenty finished turns, each answered and completed: twenty run.status widgets.
  const history: StoredEvent[] = [];
  let seq = 50_000;
  for (let turn = 0; turn < 20; turn += 1) {
    history.push(wsEvent(++seq, "user.message", { text: `ask ${turn}` }, `run_${turn}`));
    history.push(wsEvent(++seq, "tool.call", { name: "ls", ok: true }, `run_${turn}`));
    history.push(wsEvent(++seq, "agent.message", { text: `answer ${turn}` }, `run_${turn}`));
    history.push(wsEvent(++seq, "run.completed", { summary: "done" }, `run_${turn}`));
  }
  mockFetch((url) => {
    if (url.startsWith("/api/workstreams/ws_live/events")) return { events: history, hasMore: false };
    throw new Error(`unexpected fetch ${url}`);
  });

  let source: Source | null = null;
  function Harness() {
    const chat = useWorkstreamChat({ workstreamId: "ws_live", streaming: true });
    source = chat.source;
    return createElement(Chat, {
      source: chat.source,
      spec: WORKSTREAM_CHAT,
      widgets: countingWidgets,
      resetKey: "ws_live",
      composer: { ariaLabel: "Message the agent" },
    });
  }

  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(createElement(Harness)));
    await settle(10);
    assert.equal(host.querySelectorAll(".tl-item-user").length, 20, "the fetched history renders");
    const afterLoad = statusRenders;
    assert.ok(afterLoad >= 20);

    for (let index = 0; index < 5; index += 1) {
      eventLog.append(wsEvent(++seq, "user.message", { text: `next ${index}` }, "run_new"));
      eventLog.append(wsEvent(++seq, "tool.call", { name: "rg", ok: true }, "run_new"));
      await settle(30);
    }
    assert.equal(statusRenders, afterLoad, "streamed events re-render no finished row");
    assert.equal(host.querySelectorAll(".tl-item-user").length, 25);
    assert.equal(host.querySelectorAll('.activity-group[data-live="true"]').length, 1, "only the trailing burst is live");
    assert.ok(source);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test("useWorkstreamChat pages older history, merges the live tail and sends through the workstream commands", async (t) => {
  workstream = "ws_paged";
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  const page2 = [wsEvent(60_001, "user.message", { text: "oldest" }, null), wsEvent(60_002, "agent.message", { text: "old answer" })];
  const page1 = [wsEvent(60_003, "user.message", { text: "newest" }), wsEvent(60_004, "agent.message", { text: "new answer" })];
  let failOlder = true;
  const calls = mockFetch((url) => {
    if (url === "/api/workstreams/ws_paged/events?limit=500") return { events: page1, hasMore: true };
    if (url === "/api/workstreams/ws_paged/events?limit=500&before=60003") {
      if (failOlder) return new Error("offline");
      return { events: page2, hasMore: false };
    }
    if (url === "/api/commands") return { ok: true, result: { queued: true } };
    throw new Error(`unexpected fetch ${url}`);
  });

  let source: Source | null = null;
  function Harness() {
    source = useWorkstreamChat({ workstreamId: "ws_paged", streaming: false }).source;
    return null;
  }
  const root = createRoot(document.createElement("div"));
  try {
    await act(async () => root.render(createElement(Harness)));
    await settle(10);
    const texts = () => source!.view.entries.map((entry) => entry.text);
    assert.deepEqual(texts(), ["newest", "new answer"]);
    assert.equal(source!.view.hasOlder, true);

    let added = -1;
    let result: boolean | null = null;
    await act(async () => {
      result = await source!.loadOlder((count) => (added = count));
    });
    assert.equal(result, false, "a failed page reports failure and keeps hasOlder");
    assert.equal(source!.view.hasOlder, true);

    failOlder = false;
    const version = source!.view.version;
    await act(async () => {
      result = await source!.loadOlder((count) => (added = count));
    });
    assert.equal(result, true);
    assert.equal(added, 2);
    assert.ok(source!.view.version > version, "the landed page bumps the version that applies the scroll anchor");
    assert.deepEqual(texts(), ["oldest", "old answer", "newest", "new answer"]);
    assert.equal(source!.loadOlder(), null, "nothing older remains");

    eventLog.append(wsEvent(60_005, "agent.message", { text: "live" }));
    await settle(30);
    assert.deepEqual(texts().at(-1), "live");

    let sent: unknown = null;
    await act(async () => {
      sent = await source!.send("steer", { interrupt: false, attachments: [] });
    });
    assert.deepEqual(sent, { ok: true, note: "Queued — the agent picks this up when the current turn ends." });
    await act(async () => {
      await source!.decide("appr_1", "approved");
    });
    const commands = calls.filter((call) => call.url === "/api/commands").map((call) => call.body);
    assert.deepEqual(commands, [
      { type: "workstream.message", payload: { workstreamId: "ws_paged", text: "steer", attachments: [], interrupt: false } },
      { type: "approval.resolve", payload: { approvalId: "appr_1", decision: "approved" } },
    ]);
  } finally {
    await act(async () => root.unmount());
  }
});
