import assert from "node:assert/strict";
import test from "node:test";
import { CiError } from "../../apps/api/src/domain/providers/ci";
import { gitlabCheck, gitlabCheckStatus, gitlabCi } from "./ci";

test("GitLab job statuses map to the shared statuses", () => {
  assert.equal(gitlabCheckStatus("success"), "passed");
  assert.equal(gitlabCheckStatus("failed"), "failed");
  assert.equal(gitlabCheckStatus("running"), "running");
  assert.equal(gitlabCheckStatus("canceled"), "cancelled");
  assert.equal(gitlabCheckStatus("manual"), "skipped");
  assert.equal(gitlabCheckStatus("created"), "pending");
});

test("a GitLab job keeps its stage and duration", () => {
  const check = gitlabCheck({ id: 804, name: "mapping", stage: "integration", status: "failed", duration: 160.6, started_at: "2026-11-18T12:41:02Z" });
  assert.equal(check.name, "integration / mapping");
  assert.equal(check.durationSeconds, 161);
  assert.equal(check.runId, "804");
});

function fakeGitLab(t: { after(fn: () => void): void }, answer: (path: string) => { status?: number; body: unknown }) {
  const real = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = real;
  });
  globalThis.fetch = (async (url: string) => {
    const reply = answer(String(url).replace("https://gitlab.test/api/v4", ""));
    return new Response(typeof reply.body === "string" ? reply.body : JSON.stringify(reply.body), { status: reply.status ?? 200 });
  }) as typeof fetch;
}

test("GitLab reads the default branch pipeline and each open merge request's", async (t) => {
  fakeGitLab(t, (path) => {
    if (path.includes("/pipelines?ref=main")) return { body: [{ id: 10, sha: "aaa" }] };
    if (path.includes("/merge_requests?state=opened")) return { body: [{ iid: 4, title: "Four", sha: "bbb", source_branch: "four" }, { iid: 5, title: "Five", sha: "ccc", source_branch: "five" }] };
    if (path.includes("/merge_requests/4/pipelines")) return { body: [{ id: 11, sha: "bbb" }] };
    if (path.includes("/merge_requests/5/pipelines")) return { status: 403, body: {} };
    return { body: [{ id: 1, name: "test", stage: "ci", status: "success", duration: 31 }] };
  });
  const snapshot = await gitlabCi(() => "https://gitlab.test", async () => "t").snapshot("acme/app", "main");
  assert.deepEqual(snapshot.scopes.map((s) => [s.kind, s.number, s.status]), [["default", undefined, "passed"], ["change", 4, "passed"]]);
  assert.deepEqual(snapshot.denied, ["MR !5"]);
});

test("a branch GitLab has no pipeline for is an empty scope, not a failure", async (t) => {
  fakeGitLab(t, (path) => ({ body: path.includes("merge_requests") ? [] : [] }));
  const snapshot = await gitlabCi(() => "https://gitlab.test", async () => "t").snapshot("acme/app", "main");
  assert.equal(snapshot.scopes[0]?.checks.length, 0);
});

test("GitLab logs not permitted, and a missing token, are named", async (t) => {
  fakeGitLab(t, () => ({ status: 403, body: {} }));
  await assert.rejects(gitlabCi(() => "https://gitlab.test", async () => "t").logs("acme/app", "1"), (e: unknown) => e instanceof CiError && e.failure === "logs_denied");
  await assert.rejects(gitlabCi(() => "https://gitlab.test", async () => null).snapshot("a/b", "main"), (e: unknown) => e instanceof CiError && e.failure === "no_connection");
});
