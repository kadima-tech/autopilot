import assert from "node:assert/strict";
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { brokerMintUrl, mintAccessToken } from "./broker-client";

const CAPABILITY = { mintPath: "/api/broker/mint", token: "capability-secret" };

test("the mint URL keeps a control-plane path prefix", () => {
  assert.equal(
    brokerMintUrl("http://127.0.0.1:3001", "/api/broker/mint"),
    "http://127.0.0.1:3001/api/broker/mint",
  );
  assert.equal(
    brokerMintUrl("https://host.example/prefix", "/api/broker/mint"),
    "https://host.example/prefix/api/broker/mint",
  );
  assert.equal(brokerMintUrl(null, "/api/broker/mint"), null);
});

test("a mint presents the capability as a bearer and returns only the access token", async () => {
  let seen: { authorization: string | undefined; body: string } | null = null;
  const fetchImpl = (async (_url: string | URL | Request, options?: RequestInit) => {
    seen = {
      authorization: new Headers(options?.headers).get("authorization") ?? undefined,
      body: String(options?.body ?? ""),
    };
    return new Response(
      JSON.stringify({
        accessToken: "short-lived",
        expiresAt: "2030-01-01T00:00:00.000Z",
        accountId: "acct",
        planType: "plus",
        harnessId: "codex",
        billing: "subscription",
      }),
      { status: 200, headers: { "content-type": "application/json" } },
    );
  }) as unknown as typeof fetch;

  const result = await mintAccessToken({
    controlBase: "http://127.0.0.1:3001",
    capability: CAPABILITY,
    fetchImpl,
    forceRefresh: true,
  });
  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.equal(result.token.accessToken, "short-lived");
  assert.equal(result.token.billing, "subscription");
  assert.equal(JSON.stringify(result.token).includes("capability-secret"), false);
  assert.equal(seen!.authorization, "Bearer capability-secret");
  assert.equal(seen!.body, '{"forceRefresh":true}');
});

test("a broker refusal is a clear error without the capability", async () => {
  const fetchImpl = (async () =>
    new Response(JSON.stringify({ ok: false, code: "account_needs_reconnect", error: "Sign in again" }), {
      status: 409,
      headers: { "content-type": "application/json" },
    })) as unknown as typeof fetch;
  const result = await mintAccessToken({
    controlBase: "http://127.0.0.1:3001",
    capability: CAPABILITY,
    fetchImpl,
  });
  assert.equal(result.ok, false);
  if (result.ok) return;
  assert.match(result.error, /Sign in again/);
  assert.equal(result.code, "account_needs_reconnect");
  assert.equal(result.error.includes("capability-secret"), false);
});

test("the Grok helper prints the token JSON within its budget", async (t) => {
  const requests: Array<{ authorization: string | undefined; url: string }> = [];
  const server = createServer((req, res) => {
    requests.push({ authorization: req.headers.authorization, url: req.url ?? "" });
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ accessToken: "grok-token", expiresAt: new Date(Date.now() + 3600_000).toISOString() }));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise<void>((resolve) => server.close(() => resolve())));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("no server address");
  const script = fileURLToPath(new URL("../scripts/broker-mint-helper.mjs", import.meta.url));
  const child = spawn(process.execPath, [path.resolve(script)], {
    env: {
      ...process.env,
      AUTOPILOT_BROKER_MINT_URL: `http://127.0.0.1:${address.port}/api/broker/mint`,
      AUTOPILOT_BROKER_MINT_TOKEN: "grok-capability",
      AUTOPILOT_BROKER_BUDGET_MS: "3000",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => (stdout += String(chunk)));
  child.stderr.on("data", (chunk) => (stderr += String(chunk)));
  const code = await new Promise<number>((resolve) => child.on("close", (value) => resolve(value ?? 1)));
  assert.equal(code, 0, stderr);
  const parsed = JSON.parse(stdout) as { access_token: string; expires_in: number };
  assert.equal(parsed.access_token, "grok-token");
  assert.ok(parsed.expires_in > 0);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].authorization, "Bearer grok-capability");
  assert.equal(stdout.includes("grok-capability"), false);
});

test("the Grok helper fails fast without leaking the capability", async () => {
  const script = fileURLToPath(new URL("../scripts/broker-mint-helper.mjs", import.meta.url));
  const child = spawn(process.execPath, [path.resolve(script)], {
    env: { ...process.env, AUTOPILOT_BROKER_MINT_URL: "", AUTOPILOT_BROKER_MINT_TOKEN: "should-not-print" },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => (stdout += String(chunk)));
  child.stderr.on("data", (chunk) => (stderr += String(chunk)));
  const code = await new Promise<number>((resolve) => child.on("close", (value) => resolve(value ?? 1)));
  assert.notEqual(code, 0);
  assert.equal(stdout, "");
  assert.match(stderr, /AUTOPILOT_BROKER_MINT_URL is not set/);
  assert.equal(stderr.includes("should-not-print"), false);
});
