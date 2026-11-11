import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ChatEntry, ChatRef, PlanningAction } from "@autopilot/contracts";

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
const { usePlanningChat } = await import("../src/chat/sources/usePlanningChat");
const { mergeChatPages } = await import("../src/lib/chat");
const { store } = await import("../src/lib/store");

type Source = import("../src/chat/source").ChatSource;
type Call = { url: string; method: string; body: any };

const originalFetch = globalThis.fetch;
function mockFetch(routes: (call: Call) => unknown) {
  const calls: Call[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = { url: String(input), method: init?.method ?? "GET", body: init?.body ? JSON.parse(String(init.body)) : null };
    calls.push(call);
    const body = routes(call);
    if (body instanceof Error) return new Response(JSON.stringify({ error: body.message }), { status: 500 });
    return new Response(JSON.stringify(body ?? {}), { status: 200, headers: { "content-type": "application/json" } });
  }) as typeof fetch;
  return calls;
}

async function settle(ms = 0) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms));
  });
}

const at = (seq: number) => new Date(Date.UTC(2026, 10, 11, 10, 0, seq)).toISOString();
const text = (seq: number, role: "user" | "agent", value: string): ChatEntry => ({
  key: `event-${seq}`, seq, turnId: null, createdAt: at(seq), role, kind: "text", eventType: role === "user" ? "user.message" : "agent.message", text: value,
});
const proposal: PlanningAction = {
  id: "act_1",
  conversationId: "c1",
  action: { kind: "create_task", title: "Ticket", objective: "Outcome", status: "backlog" } as PlanningAction["action"],
  reason: "One outcome",
  status: "pending",
  result: null,
  createdAt: at(5),
};

test("planning widgets read the surface's tasks and the action the server attaches to an outcome", async () => {
  const { renderToStaticMarkup } = await import("react-dom/server");
  const { planningWidgetsFor } = await import("../src/chat/widgets/sets");
  const { INERT_WIDGET_CTX, renderWidget } = await import("../src/chat/widgets/registry");
  const update = { ...proposal, id: "act_2", status: "applied", action: { kind: "update_task", taskId: "t1", status: "done" } } as PlanningAction;
  const registry = planningWidgetsFor({ actions: [], tasks: [{ id: "t1", title: "Billing" }] });
  const outcome: ChatEntry = {
    key: "event-7", seq: 7, turnId: null, createdAt: at(7), role: "system", kind: "widget", eventType: "action.result",
    widget: { type: "planning.action", data: { kind: "outcome", actionId: "act_2", payload: { actionId: "act_2", ok: true }, action: update } },
  };
  const card: ChatEntry = { ...outcome, key: "event-8", widget: { type: "planning.action", data: { kind: "proposal", action: { ...update, status: "pending" } } } };
  const html = renderToStaticMarkup(createElement("div", null, renderWidget(outcome, registry, INERT_WIDGET_CTX), renderWidget(card, registry, INERT_WIDGET_CTX)));
  assert.match(html, /Applied · Update task: Billing/);
  assert.match(html, /<strong>Billing<\/strong>/, "a proposal that names a task id shows the task's title");
});

test("mergeChatPages keeps older pages and lets a refetched newest page win", () => {
  const older = [text(1, "user", "a"), text(2, "agent", "b"), text(3, "user", "c")];
  const latest = [text(3, "user", "c (edited)"), text(4, "agent", "d")];
  assert.deepEqual(mergeChatPages(older, latest).map((entry) => entry.text), ["a", "b", "c (edited)", "d"]);
  assert.equal(mergeChatPages([], latest), latest);
});

test("usePlanningChat reads the server projection, pages, merges streamed rows and sends with a request key", async (t) => {
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  let latest: ChatEntry[] = [text(10, "user", "Plan the release"), text(11, "agent", "Here is a plan")];
  let failSend = true;
  const calls = mockFetch((call) => {
    if (call.url === "/api/chat/planning/c1?limit=1000") return { turn: null, entries: latest, hasOlder: true };
    if (call.url === "/api/chat/planning/c1?limit=1000&before=10") return { turn: null, entries: [text(4, "user", "Earlier ask"), text(5, "agent", "Earlier answer")], hasOlder: false };
    if (call.url === "/api/planning/conversations/c1/messages") return failSend ? new Error("runtime offline") : { ok: true };
    return {};
  });

  let chat: ReturnType<typeof usePlanningChat> | null = null;
  const sent: string[] = [];
  const ref: ChatRef = { surface: "planning", id: "c1" };
  function Harness() {
    chat = usePlanningChat({ ref, active: false, resolveConversation: async () => "c1", onSent: (id) => void sent.push(id) });
    return null;
  }
  const root = createRoot(document.createElement("div"));
  try {
    await act(async () => root.render(createElement(Harness)));
    await settle(10);
    const source = () => chat!.source as Source;
    const texts = () => source().view.entries.map((entry) => entry.text);
    assert.deepEqual(texts(), ["Plan the release", "Here is a plan"]);
    assert.equal(source().view.hasOlder, true);

    let added = 0;
    await act(async () => {
      await source().loadOlder((count) => (added = count));
    });
    assert.equal(added, 2);
    assert.deepEqual(texts(), ["Earlier ask", "Earlier answer", "Plan the release", "Here is a plan"]);
    assert.equal(source().view.hasOlder, false);

    // A streamed row for this chat refetches the newest page; older pages stay.
    latest = [...latest, text(12, "user", "Next"), text(14, "agent", "Streaming answer")];
    store.emitChat({ surface: "planning", id: "c1", event: { seq: 14 } as never });
    store.emitChat({ surface: "planning", id: "other", event: { seq: 15 } as never });
    await settle(250);
    assert.deepEqual(texts(), ["Earlier ask", "Earlier answer", "Plan the release", "Here is a plan", "Next", "Streaming answer"]);
    assert.equal(calls.filter((call) => call.url === "/api/chat/planning/c1?limit=1000").length, 2, "one refetch per burst, none for other chats");

    let result: unknown;
    await act(async () => {
      result = await source().send("Ship it", { interrupt: false, attachments: [], adapter: "claude", model: "" });
    });
    assert.deepEqual(result, { ok: false, error: "runtime offline" });
    failSend = false;
    await act(async () => {
      result = await source().send("Ship it", { interrupt: false, attachments: [] });
    });
    assert.deepEqual(result, { ok: true });
    assert.deepEqual(sent, ["c1"]);
    const posts = calls.filter((call) => call.url === "/api/planning/conversations/c1/messages").map((call) => call.body);
    assert.equal(posts.length, 2);
    assert.equal(posts[0].requestId, posts[1].requestId, "a retried message keeps its idempotency key");
    assert.deepEqual({ ...posts[0], requestId: "" }, { text: "Ship it", requestId: "", adapter: "claude", model: "default" });

    await act(async () => {
      await source().stop!();
    });
    assert.ok(calls.some((call) => call.url === "/api/planning/conversations/c1/stop" && call.method === "POST"));
  } finally {
    await act(async () => root.unmount());
  }
});

test("usePlanningChat routes a widget decision to the action or the refinement session it names", async (t) => {
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  const entries: ChatEntry[] = [
    { key: "event-5-act_1", seq: 5, turnId: null, createdAt: at(5), role: "agent", kind: "widget", widget: { type: "planning.action", data: { kind: "proposal", action: proposal } } },
    { key: "event-6", seq: 6, turnId: null, createdAt: at(6), role: "agent", kind: "widget", widget: { type: "planning.refinement", data: { session: { id: "nref_1" }, actions: [] } } },
  ];
  const calls = mockFetch((call) => (call.url.startsWith("/api/chat/") ? { turn: null, entries, hasOlder: false } : { ok: true }));
  let source: Source | null = null;
  const performed: string[] = [];
  function Harness() {
    source = usePlanningChat({
      ref: { surface: "planning", id: "c1" },
      active: false,
      resolveConversation: async () => "c1",
      perform: async (fn) => {
        performed.push("perform");
        await fn();
      },
    }).source;
    return null;
  }
  const root = createRoot(document.createElement("div"));
  try {
    await act(async () => root.render(createElement(Harness)));
    await settle(10);
    await act(async () => {
      await source!.decide("act_1", "apply");
      await source!.decide("nref_1", "dismiss", ["act_9"]);
    });
    const decisions = calls.filter((call) => call.method === "POST").map((call) => [call.url, call.body]);
    assert.deepEqual(decisions, [
      ["/api/planning/conversations/c1/actions/act_1", { decision: "apply" }],
      ["/api/planning/conversations/c1/refinements/nref_1/decisions", { decision: "dismiss", actionIds: ["act_9"] }],
    ]);
    assert.deepEqual(performed, ["perform", "perform"], "decisions run inside the surface's busy/error wrapper");
  } finally {
    await act(async () => root.unmount());
  }
});

test("useDesignChat derives the conversation until the stored stream lands, then follows it and sends design commands", async (t) => {
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  const { useDesignChat } = await import("../src/chat/sources/useDesignChat");
  const review = {
    id: "r1",
    brief: "# Checkout\nMake paying obvious.",
    createdAt: at(0),
    conversation: [],
    versions: [{
      id: "v1", stage: "directions", version: 1, notes: "", createdAt: at(2),
      artifact: { title: "Designs", body: "", format: "markdown", options: [{ id: "opt_a", name: "Calm", summary: "s", body: "b" }] },
    }],
    gates: [],
  } as unknown as import("@autopilot/contracts").DesignReviewView;
  let stream: ChatEntry[] = [text(20, "agent", "Thinking about the layout")];
  const calls = mockFetch((call) => {
    if (call.url === "/api/chat/design/r1?limit=1000") return { turn: null, entries: stream, hasOlder: false };
    if (call.url === "/api/commands") return { ok: true, result: { review: { id: "r1" } } };
    return {};
  });
  let source: Source | null = null;
  const results: unknown[] = [];
  function Harness() {
    source = useDesignChat({ reviewId: "r1", review, picks: () => ({ harness: "claude", model: "default" }), onResult: (result) => void results.push(result.result) });
    return null;
  }
  const { renderToStaticMarkup } = await import("react-dom/server");
  renderToStaticMarkup(createElement(Harness));
  assert.deepEqual(source!.view.entries.map((entry) => entry.widget?.type ?? entry.kind), ["design.brief", "design.stage", "design.options"], "the review record renders before any fetch");

  const root = createRoot(document.createElement("div"));
  try {
    await act(async () => root.render(createElement(Harness)));
    await settle(10);
    assert.deepEqual(source!.view.entries.map((entry) => entry.text), ["Thinking about the layout"]);

    stream = [...stream, text(21, "agent", "Drew four options")];
    store.emitChat({ surface: "design", id: "r1", event: { seq: 21 } as never });
    await settle(250);
    assert.deepEqual(source!.view.entries.map((entry) => entry.text), ["Thinking about the layout", "Drew four options"]);

    await act(async () => {
      await source!.send("Make it warmer", { interrupt: false, attachments: [] });
      await source!.decide("opt_a", "pick");
    });
    const commands = calls.filter((call) => call.url === "/api/commands").map((call) => call.body);
    assert.deepEqual(commands, [
      { type: "design.message.send", payload: { reviewId: "r1", text: "Make it warmer", harness: "claude", model: "default" } },
      { type: "design.design.pick", payload: { reviewId: "r1", optionId: "opt_a", note: "Picked Calm." } },
    ]);
    assert.equal(results.length, 2, "each command's result reaches the surface");
  } finally {
    await act(async () => root.unmount());
  }
});
