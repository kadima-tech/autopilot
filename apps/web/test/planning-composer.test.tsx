import assert from "node:assert/strict";
import test from "node:test";
import {
  handlePlanningComposerKey,
  planningComposerKey,
  sendPlanningReply,
  type PlanningReplyRequest,
} from "../src/lib/planningComposer";

function sender({
  text,
  post,
  resolveConversation = async () => "conv_1",
  createRequestId = () => "req_1",
  inFlight = { current: false },
  requestKey = { current: null as string | null },
  busy = false,
  active = false,
  adapter,
  model,
}: {
  text: string;
  post: (conversationId: string, body: PlanningReplyRequest) => Promise<unknown>;
  resolveConversation?: () => Promise<string>;
  createRequestId?: () => string;
  inFlight?: { current: boolean };
  requestKey?: { current: string | null };
  busy?: boolean;
  active?: boolean;
  adapter?: string;
  model?: string;
}) {
  return sendPlanningReply({
    text,
    busy,
    active,
    inFlight,
    requestKey,
    createRequestId,
    resolveConversation,
    post,
    adapter,
    model,
  });
}

test("Return sends while Shift+Return is left for the textarea's newline", () => {
  assert.equal(planningComposerKey({ key: "Enter" }), "send");
  assert.equal(planningComposerKey({ key: "Enter", shiftKey: false }), "send");
  assert.equal(planningComposerKey({ key: "Enter", shiftKey: true }), "newline");
  assert.equal(planningComposerKey({ key: "a" }), "ignore");
});

test("an IME composition Enter never sends", () => {
  assert.equal(planningComposerKey({ key: "Enter", isComposing: true }), "ignore");
  assert.equal(planningComposerKey({ key: "Enter", keyCode: 229 }), "ignore");
  assert.equal(planningComposerKey({ key: "Process", isComposing: true }), "ignore");
});

test("empty or whitespace-only input never sends", async () => {
  let posts = 0;
  for (const text of ["", " ", "\n\t "]) {
    const result = await sender({
      text,
      post: async () => {
        posts++;
      },
    });
    assert.equal(result.status, "ignored");
  }
  assert.equal(posts, 0);
});

test("Return sends the trimmed reply, then clears the request key", async () => {
  const requestKey = { current: null as string | null };
  const calls: { conversationId: string; body: PlanningReplyRequest }[] = [];
  const result = await sender({
    text: "  Ship the release.  \n",
    requestKey,
    createRequestId: () => "req_return",
    resolveConversation: async () => "conv_return",
    post: async (conversationId, body) => {
      calls.push({ conversationId, body });
    },
  });

  assert.deepEqual(result, { status: "sent", conversationId: "conv_return", requestId: "req_return" });
  assert.deepEqual(calls, [
    { conversationId: "conv_return", body: { text: "Ship the release.", requestId: "req_return" } },
  ]);
  assert.equal(requestKey.current, null);
});

test("the next message carries a chosen harness and model", async () => {
  const calls: { conversationId: string; body: PlanningReplyRequest }[] = [];
  const result = await sender({
    text: "Try this model instead.",
    adapter: "  claude  ",
    model: "  claude/sonnet  ",
    post: async (conversationId, body) => {
      calls.push({ conversationId, body });
    },
  });
  assert.equal(result.status, "sent");
  assert.deepEqual(calls[0]?.body, {
    text: "Try this model instead.",
    requestId: "req_1",
    adapter: "claude",
    model: "claude/sonnet",
  });
});

test("no chooser means the project setting, not an empty override", async () => {
  const calls: PlanningReplyRequest[] = [];
  await sender({ text: "Keep the project model.", post: async (_id, body) => void calls.push(body) });
  assert.equal("adapter" in (calls[0] ?? {}), false);
  assert.equal("model" in (calls[0] ?? {}), false);
});

test("Return prevents the default and sends, while Shift+Return leaves the newline alone", () => {
  const sent: string[] = [];
  const prevented: string[] = [];
  const press = (label: string, event: Parameters<typeof planningComposerKey>[0]) =>
    handlePlanningComposerKey({ ...event, preventDefault: () => prevented.push(label) }, () => sent.push(label));

  assert.equal(press("return", { key: "Enter" }), "send");
  assert.equal(press("shift+return", { key: "Enter", shiftKey: true }), "newline");
  assert.equal(press("ime", { key: "Enter", isComposing: true }), "ignore");

  assert.deepEqual(sent, ["return"]);
  assert.deepEqual(prevented, ["return"]);
});

test("the Send button and Return share one in-flight guard", async () => {
  let posts = 0;
  let finishConversation!: (id: string) => void;
  const conversation = new Promise<string>((resolve) => {
    finishConversation = resolve;
  });
  const inFlight = { current: false };
  const sendFromKeyboard = sender({
    text: "Ship it",
    inFlight,
    resolveConversation: () => conversation,
    post: async () => {
      posts++;
    },
  });
  // A click (or a second Return) while the first send is still resolving the
  // conversation must not reach the network a second time.
  const sendFromButton = await sender({
    text: "Ship it",
    inFlight,
    resolveConversation: () => conversation,
    post: async () => {
      posts++;
    },
  });

  assert.equal(sendFromButton.status, "ignored");
  assert.equal(inFlight.current, true);
  finishConversation("conv_shared");
  assert.equal((await sendFromKeyboard).status, "sent");
  assert.equal(posts, 1);
  assert.equal(inFlight.current, false);
});

test("a failed send keeps its request key so a retry is idempotent", async () => {
  const requestKey = { current: null as string | null };
  let created = 0;
  let attempts = 0;
  const requestIds: string[] = [];
  const run = () =>
    sender({
      text: "Ship it",
      requestKey,
      createRequestId: () => `req_${++created}`,
      post: async (_conversationId, body) => {
        requestIds.push(body.requestId);
        if (++attempts === 1) throw new Error("offline");
      },
    });

  const first = await run();
  assert.equal(first.status, "failed");
  assert.equal(requestKey.current, "req_1");

  const retry = await run();
  assert.equal(retry.status, "sent");
  assert.deepEqual(requestIds, ["req_1", "req_1"]);
  assert.equal(requestKey.current, null);
});

test("a busy or active PM does not accept a second reply", async () => {
  let posts = 0;
  const post = async () => {
    posts++;
  };
  assert.equal((await sender({ text: "Later", busy: true, post })).status, "ignored");
  assert.equal((await sender({ text: "Later", active: true, post })).status, "ignored");
  assert.equal(posts, 0);
});
