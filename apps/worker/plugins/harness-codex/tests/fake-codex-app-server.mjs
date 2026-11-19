#!/usr/bin/env node
/*
 * A tiny fake `codex app-server` for the bridge tests.
 *
 * It speaks the same newline-delimited JSON-RPC and forces the refresh callback
 * immediately after `account/login/start`, which is the spike's observed
 * behaviour. It uses fake tokens only and never contacts a vendor.
 */

let nextId = 100;
const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);
const respond = (id, result) => send({ id, result });
const notify = (method, params) => send({ method, params });
const request = (method, params) => send({ id: nextId++, method, params });

let buffer = "";
let loginId = null;
let loginCompleted = false;
const refreshWaiters = new Map();

function completeLogin(success, error) {
  if (loginCompleted) return;
  loginCompleted = true;
  notify("account/login/completed", { loginId: null, success, error: error ?? null });
}

process.stdin.on("data", (chunk) => {
  buffer += chunk.toString("utf8");
  let index = buffer.indexOf("\n");
  while (index >= 0) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    if (line) handle(JSON.parse(line));
    index = buffer.indexOf("\n");
  }
});

function handle(message) {
  // Response to our server-initiated refresh request.
  if (message.id !== undefined && message.method === undefined) {
    const waiter = refreshWaiters.get(Number(message.id));
    if (waiter) {
      refreshWaiters.delete(Number(message.id));
      waiter(message);
    }
    return;
  }
  switch (message.method) {
    case "initialize":
      respond(message.id, { userAgent: "fake-codex-app-server/0.167.0", codexHome: process.cwd() });
      return;
    case "initialized":
      return;
    case "account/login/start": {
      loginId = message.id;
      respond(message.id, { type: "chatgptAuthTokens" });
      notify("account/updated", { authMode: "chatgptAuthTokens", planType: message.params.chatgptPlanType ?? null });
      const refreshId = nextId++;
      refreshWaiters.set(refreshId, (reply) => {
        if (reply.error) {
          completeLogin(false, reply.error.message ?? "refresh failed");
          return;
        }
        completeLogin(true, null);
      });
      send({
        id: refreshId,
        method: "account/chatgptAuthTokens/refresh",
        params: { reason: "unauthorized", previousAccountId: message.params.chatgptAccountId },
      });
      return;
    }
    case "thread/start":
    case "thread/resume":
      respond(message.id, { thread: { id: "thread-fake" } });
      notify("thread/started", { thread: { id: "thread-fake" } });
      return;
    case "turn/start": {
      // Codex rejects an `image` input whose url is not a data URL; a file on
      // disk is a `localImage`.
      for (const item of message.params?.input ?? []) {
        if (item.type === "image" && !String(item.url).startsWith("data:")) {
          send({ id: message.id, error: { code: -32600, message: "image_url must be a base64 data URL" } });
          return;
        }
      }
      respond(message.id, { turn: { id: "turn-fake" } });
      setTimeout(() => {
        notify("item/completed", {
          item: { type: "agentMessage", text: "hello from the fake app-server" },
        });
        notify("turn/completed", { turn: { id: "turn-fake", status: "completed", error: null } });
      }, 10);
      return;
    }
    default:
      if (message.id !== undefined) {
        send({ id: message.id, error: { code: -32601, message: `unknown method ${message.method}` } });
      }
  }
}
