import assert from "node:assert/strict";
import test from "node:test";
import type { HarnessModel } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import {
  DEFAULT_JEV_ENDPOINT,
  DEFAULT_JEV_MODEL,
  chooseModelWithJev,
  loadJevCredential,
  projectRoutingView,
  resolveJevConfig,
  saveJevApiKey,
  type JevCredential,
} from "./jev-routing";

const MODELS: HarnessModel[] = [
  { id: "sonnet", label: "Sonnet", description: "fast" },
  { id: "opus", label: "Opus", description: "deep", default: true },
];

function credential(apiKey = "sk-jev-super-secret"): JevCredential {
  return { apiKey, source: "project", integrationId: "int_1" };
}

function answer(choice: string, confidence = 0.82, kind = "implementation") {
  return {
    code: 0,
    message: "ok",
    data: {
      result: {
        answers: {
          model: { type: "choice", choice, probabilities: { [choice]: confidence }, confidence },
          task_kind: { type: "choice", choice: kind, probabilities: { [kind]: 1 }, confidence: 1 },
        },
        usage: { input_tokens: 0, output_tokens: 0 },
        elapsedMs: 10,
      },
      creditsUsed: 1,
    },
  };
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

test("Jev config uses the documented endpoint and model unless overridden", () => {
  const base = resolveJevConfig({ env: {} });
  assert.equal(base.endpoint, DEFAULT_JEV_ENDPOINT);
  assert.equal(base.model, DEFAULT_JEV_MODEL);
  assert.equal(base.timeoutMs, 2_500);

  const overridden = resolveJevConfig({
    env: { JEV_API_URL: "https://jev.internal.test/v1/systemone", JEV_MODEL: "typesafe/jev-test", JEV_TIMEOUT_MS: "900" },
  });
  assert.equal(overridden.endpoint, "https://jev.internal.test/v1/systemone");
  assert.equal(overridden.model, "typesafe/jev-test");
  assert.equal(overridden.timeoutMs, 900);

  // A nonsensical endpoint does not silently become an arbitrary URL.
  const invalid = resolveJevConfig({ env: { JEV_API_URL: "not a url" } });
  assert.equal(invalid.endpoint, DEFAULT_JEV_ENDPOINT);
  // A timeout is bounded so a slow decision cannot hold task creation open.
  assert.equal(resolveJevConfig({ env: { JEV_TIMEOUT_MS: "999999" } }).timeoutMs, 10_000);
  assert.equal(resolveJevConfig({ env: { JEV_TIMEOUT_MS: "1" } }).timeoutMs, 250);
});

test("a configured Jev chooses a live model and records a readable reason", async () => {
  const captured: Array<{ url: string; init?: RequestInit }> = [];
  const result = await chooseModelWithJev(
    {
      credential: credential(),
      adapter: "claude",
      harnessName: "Claude Code",
      title: "Fix the checkout race",
      objective: "The cart total loses a line item under concurrent writes.",
      prompt: "Fix the checkout race. The cart total loses a line item.",
      risk: "high",
      models: MODELS,
    },
    {
      env: {},
      fetchImpl: (async (url: string, init?: RequestInit) => {
        captured.push({ url: String(url), init });
        return jsonResponse(answer("opus"));
      }) as unknown as typeof fetch,
    },
  );

  assert.equal(result.ok, true);
  assert.equal(result.ok && result.model, "opus");
  assert.equal(result.ok && result.kind, "implementation");
  assert.equal(result.ok && result.confidence, 0.82);
  assert.match(result.ok ? result.reason : "", /Jev chose Opus \(opus\).*confidence 82%/);
  assert.equal(captured[0]?.url, DEFAULT_JEV_ENDPOINT);
  const headers = captured[0]?.init?.headers as Record<string, string>;
  assert.equal(headers.Authorization, "Bearer sk-jev-super-secret");
  assert.equal(headers["Content-Type"], "application/json");
  const body = JSON.parse(String(captured[0]?.init?.body));
  assert.equal(body.model, DEFAULT_JEV_MODEL);
  assert.equal(body.questions.model.type, "choice");
  assert.deepEqual(Object.keys(body.questions.model.criteria).sort(), ["opus", "sonnet"]);
  assert.equal(body.questions.task_kind.type, "choice");
  assert.match(body.state.prompt, /checkout race/);
  assert.equal(JSON.stringify(body).includes("sk-jev-super-secret"), false, "the key never enters the request state");
});

test("an unconfigured Jev falls back without a network call", async () => {
  let calls = 0;
  const result = await chooseModelWithJev(
    { credential: null, adapter: "claude", prompt: "x", models: MODELS },
    {
      env: {},
      fetchImpl: (async () => {
        calls += 1;
        return jsonResponse(answer("opus"));
      }) as unknown as typeof fetch,
    },
  );
  assert.equal(calls, 0);
  assert.equal(result.ok, false);
  assert.equal(result.ok ? "" : result.code, "unconfigured");
  assert.match(result.ok ? "" : result.reason, /not configured.*harness default/i);
});

test("an unsupported Jev choice falls back and never becomes the run's model", async () => {
  const result = await chooseModelWithJev(
    { credential: credential(), adapter: "claude", prompt: "x", models: MODELS },
    {
      env: {},
      fetchImpl: (async () => jsonResponse(answer("haiku-retired"))) as unknown as typeof fetch,
    },
  );
  assert.equal(result.ok, false);
  assert.equal(result.ok ? "" : result.code, "unsupported");
  assert.match(result.ok ? "" : result.reason, /does not currently report.*harness default/i);
  assert.equal(JSON.stringify(result).includes("sk-jev-super-secret"), false);
});

test("a slow Jev request times out inside the budget and falls back", async () => {
  const started = Date.now();
  const result = await chooseModelWithJev(
    { credential: credential(), adapter: "claude", prompt: "x", models: MODELS },
    {
      env: {},
      timeoutMs: 300,
      fetchImpl: ((_url: string, init?: RequestInit) =>
        new Promise((_resolve, reject) => {
          init?.signal?.addEventListener("abort", () =>
            reject(Object.assign(new Error("aborted"), { name: "AbortError" })),
          );
        })) as unknown as typeof fetch,
    },
  );
  assert.equal(result.ok, false);
  assert.equal(result.ok ? "" : result.code, "timeout");
  assert.match(result.ok ? "" : result.reason, /did not answer within 300ms.*harness default/i);
  assert.ok(Date.now() - started < 1_000, "the timeout is bounded");
});

test("HTTP, network and malformed responses fall back with credential-free reasons", async () => {
  const cases: Array<[string, typeof fetch, string]> = [
    ["invalid_key", (async () => jsonResponse({ error: "bad key" }, 401)) as unknown as typeof fetch, "rejected the saved API key"],
    ["rate_limited", (async () => jsonResponse({ error: "slow down" }, 429)) as unknown as typeof fetch, "rate limiting"],
    ["http_error", (async () => jsonResponse({ error: "boom" }, 500)) as unknown as typeof fetch, "HTTP 500"],
    ["unreachable", (async () => Promise.reject(new Error("socket closed"))) as unknown as typeof fetch, "could not be reached"],
    ["invalid_response", (async () => jsonResponse({ code: 0, data: {} })) as unknown as typeof fetch, "invalid decision"],
  ];
  for (const [code, fetchImpl, wording] of cases) {
    const result = await chooseModelWithJev(
      { credential: credential(), adapter: "claude", prompt: "x", models: MODELS },
      { env: {}, fetchImpl },
    );
    assert.equal(result.ok, false, code);
    assert.equal(result.ok ? "" : result.code, code);
    assert.match(result.ok ? "" : result.reason, new RegExp(wording, "i"));
    assert.equal(JSON.stringify(result).includes("sk-jev-super-secret"), false);
  }
});

test("a harness with no live list never calls Jev", async () => {
  let calls = 0;
  const result = await chooseModelWithJev(
    { credential: credential(), adapter: "claude", prompt: "x", models: [] },
    {
      env: {},
      fetchImpl: (async () => {
        calls += 1;
        return jsonResponse(answer("opus"));
      }) as unknown as typeof fetch,
    },
  );
  assert.equal(calls, 0);
  assert.equal(result.ok, false);
  assert.equal(result.ok ? "" : result.code, "no_models");
  assert.match(result.ok ? "" : result.reason, /no live model list.*harness default/i);
});

test("the project key is stored in the existing credential store, wins over env, and is revocable", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug) values ('p1','Checkout','checkout')`);

  assert.equal(await loadJevCredential(db, "p1", {}), null);
  assert.deepEqual(await saveJevApiKey(db, "p1", "sk-project-key"), { ok: true });

  const project = await loadJevCredential(db, "p1", { JEV_API_KEY: "sk-env-key" });
  assert.equal(project?.apiKey, "sk-project-key");
  assert.equal(project?.source, "project");

  const view = await projectRoutingView(db, "p1", { autoRouteModels: false }, { env: { JEV_API_KEY: "sk-env-key" } });
  assert.equal(view.autoRouteModels, false);
  assert.equal(view.jev.configured, true);
  assert.equal(view.jev.source, "project");
  assert.equal(JSON.stringify(view).includes("sk-project-key"), false, "the view never exposes the key");

  // Revoking the project key falls back to the environment (if set), then to
  // unconfigured. Saved model choices live elsewhere and are untouched.
  assert.deepEqual(await saveJevApiKey(db, "p1", null), { ok: true });
  const environment = await loadJevCredential(db, "p1", { JEV_API_KEY: "sk-env-key" });
  assert.equal(environment?.apiKey, "sk-env-key");
  assert.equal(environment?.source, "environment");
  assert.equal(await loadJevCredential(db, "p1", {}), null);

  const rows = await db.rows<{ provider: string }>(`select provider from project_integrations where project_id='p1'`);
  assert.deepEqual(rows, [], "revocation removes the credential row");
});

test("known failures do not leak the key into the error or the fallback record", async () => {
  const result = await chooseModelWithJev(
    { credential: credential(), adapter: "claude", prompt: "x", models: MODELS },
    {
      env: {},
      fetchImpl: (async () =>
        jsonResponse({ error: "Authorization: Bearer sk-jev-super-secret", code: 1 }, 401)) as unknown as typeof fetch,
    },
  );
  assert.equal(result.ok, false);
  assert.doesNotMatch(JSON.stringify(result), /super-secret|Bearer/i);
});
