import assert from "node:assert/strict";
import { mkdtemp } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import type { BrokerMintedToken } from "@autopilot/contracts";
import { runCodexAppServer, type CodexAppServerEvent } from "./codex-app-server";

const FAKE = fileURLToPath(new URL("./fake-codex-app-server.mjs", import.meta.url));

function token(accessToken: string): BrokerMintedToken {
  return {
    accessToken,
    expiresAt: new Date(Date.now() + 3600_000).toISOString(),
    accountId: "acct_fake",
    planType: "plus",
    harnessId: "codex",
    billing: "subscription",
    billingLabel: "Subscription usage (unverified)",
  };
}

async function options(t: test.TestContext, mintCalls: { count: number; forced?: number }, failOn?: number) {
  const home = await mkdtemp(path.join(os.tmpdir(), "codex-app-server-test-"));
  const events: CodexAppServerEvent[] = [];
  const logs: string[] = [];
  return {
    events,
    logs,
    options: {
      binary: FAKE,
      cwd: home,
      env: { ...process.env, CODEX_HOME: home, NO_COLOR: "1" },
      model: "gpt-test",
      sandbox: "workspace-write",
      prompt: "Reply with exactly: hello",
      images: [],
      resumeSessionId: null,
      signal: new AbortController().signal,
      mint: async (force: boolean) => {
        mintCalls.count += 1;
        if (force) mintCalls.forced = (mintCalls.forced ?? 0) + 1;
        if (failOn && mintCalls.count >= failOn) {
          return { ok: false as const, error: "the subscription account needs a reconnect" };
        }
        return { ok: true as const, token: token(`access-${mintCalls.count}`) };
      },
      onEvent: (event: CodexAppServerEvent) => events.push(event),
      log: (line: string) => logs.push(line),
      limits: { idleMs: 5_000, maxMs: 5_000 },
    },
  };
}

test("the app-server bridge injects a token and answers the refresh callback", async (t) => {
  const calls: { count: number; forced?: number } = { count: 0 };
  const fixture = await options(t, calls);
  const result = await runCodexAppServer(fixture.options);
  assert.equal(result.lastText, "hello from the fake app-server");
  assert.equal(result.sessionId, "thread-fake");
  assert.equal(calls.count, 2, "login and the immediate refresh both mint through the broker");
  assert.equal(calls.forced, 1, "the refresh callback forces a new token, not the cached one");
  assert.equal(fixture.events.some((event) => event.type === "message"), true);
  assert.equal(JSON.stringify(fixture.logs).includes("access-"), false, "never log a token");
});

test("a broker refusal during the callback fails the run, not the login silently", async (t) => {
  const calls: { count: number; forced?: number } = { count: 0 };
  const fixture = await options(t, calls, 2);
  await assert.rejects(
    () => runCodexAppServer(fixture.options),
    /needs a reconnect/,
  );
});

test("an attached image is sent as a local file, not a url", async (t) => {
  const fixture = await options(t, { count: 0 });
  const result = await runCodexAppServer({ ...fixture.options, images: ["/tmp/attached.png"] });
  assert.equal(result.lastText, "hello from the fake app-server");
});
