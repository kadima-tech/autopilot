import assert from "node:assert/strict";
import test from "node:test";
import { CiError } from "../../apps/api/src/domain/providers/ci";
import { githubCheck, githubCheckStatus, githubCi } from "./ci";

test("GitHub check runs map to the shared statuses", () => {
  assert.equal(githubCheckStatus("completed", "success"), "passed");
  assert.equal(githubCheckStatus("completed", "failure"), "failed");
  assert.equal(githubCheckStatus("completed", "timed_out"), "failed");
  assert.equal(githubCheckStatus("completed", "skipped"), "skipped");
  assert.equal(githubCheckStatus("completed", "cancelled"), "cancelled");
  assert.equal(githubCheckStatus("in_progress", null), "running");
  assert.equal(githubCheckStatus("queued", null), "pending");
});

test("a finished check has its duration; a running one counts up to now", () => {
  const done = githubCheck({ id: 7, name: "test", status: "completed", conclusion: "success", started_at: "2026-11-18T12:00:00Z", completed_at: "2026-11-18T12:02:41Z" });
  assert.equal(done.durationSeconds, 161);
  assert.equal(done.runId, "7");
  const live = githubCheck({ id: 8, name: "build", status: "in_progress", started_at: "2026-11-18T12:00:00Z" }, Date.parse("2026-11-18T12:01:03Z"));
  assert.equal(live.durationSeconds, 63);
});

function fakeGitHub(t: { after(fn: () => void): void }, answer: (path: string) => { status?: number; body: unknown }) {
  const real = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = real;
  });
  globalThis.fetch = (async (url: string) => {
    const reply = answer(String(url).replace("https://api.github.com", ""));
    return new Response(typeof reply.body === "string" ? reply.body : JSON.stringify(reply.body), { status: reply.status ?? 200 });
  }) as typeof fetch;
}

test("GitHub reads the default branch and each open pull request, naming one it may not read", async (t) => {
  fakeGitHub(t, (path) => {
    if (path.startsWith("/repos/acme/app/commits/main")) return { body: { sha: "aaa" } };
    if (path.startsWith("/repos/acme/app/pulls")) {
      return { body: [{ number: 1, title: "One", head: { sha: "bbb", ref: "one" } }, { number: 2, title: "Two", head: { sha: "ccc", ref: "two" } }] };
    }
    if (path.includes("/commits/ccc/")) return { status: 403, body: {} };
    return { body: { check_runs: [{ id: 1, name: "test", status: "completed", conclusion: "failure", started_at: "2026-11-18T12:00:00Z", completed_at: "2026-11-18T12:00:30Z" }] } };
  });
  const snapshot = await githubCi(async () => "token").snapshot("acme/app", "main");
  assert.deepEqual(snapshot.scopes.map((s) => [s.kind, s.number, s.sha, s.status]), [["default", undefined, "aaa", "failed"], ["change", 1, "bbb", "failed"]]);
  assert.deepEqual(snapshot.denied, ["PR #2"]);
});

test("GitHub without a token is a connection problem, and a rejected one says so", async (t) => {
  await assert.rejects(githubCi(async () => null).snapshot("acme/app", "main"), (e: unknown) => e instanceof CiError && e.failure === "no_connection");
  fakeGitHub(t, () => ({ status: 401, body: {} }));
  await assert.rejects(githubCi(async () => "bad").snapshot("acme/app", "main"), (e: unknown) => e instanceof CiError && e.failure === "no_connection");
});

test("GitHub logs that are not permitted are their own failure", async (t) => {
  fakeGitHub(t, () => ({ status: 403, body: {} }));
  await assert.rejects(githubCi(async () => "t").logs("acme/app", "7"), (e: unknown) => e instanceof CiError && e.failure === "logs_denied");
});
