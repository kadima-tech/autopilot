import assert from "node:assert/strict";
import test from "node:test";
import { CiError } from "../../apps/plugin-host/src/domain/providers/ci";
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

test("GitLab reads the default branch's latest pipeline", async (t) => {
  fakeGitLab(t, (path) => {
    if (path.includes("/pipelines?ref=main")) return { body: [{ id: 10, sha: "aaa" }] };
    if (path.includes("/pipelines/10/jobs")) return { body: [{ id: 1, name: "test", stage: "ci", status: "success", duration: 31 }] };
    return { status: 500, body: {} };
  });
  const head = await gitlabCi(() => "https://gitlab.test", async () => "t").head("acme/app", "main");
  assert.deepEqual([head.sha, head.status, head.checks[0]?.name], ["aaa", "passed", "ci / test"]);
});

test("a branch GitLab has no pipeline for is an empty scope, not a failure", async (t) => {
  fakeGitLab(t, () => ({ body: [] }));
  const head = await gitlabCi(() => "https://gitlab.test", async () => "t").head("acme/app", "main");
  assert.deepEqual([head.status, head.checks.length], ["skipped", 0]);
});

test("a branch's runs include its merge request's pipelines once, newest first", async (t) => {
  fakeGitLab(t, (path) => {
    if (path.includes("/pipelines?ref=feature")) {
      return { body: [{ id: 20, iid: 7, sha: "bbb", status: "success", source: "push", created_at: "2026-11-20T02:00:00Z", updated_at: "2026-11-20T02:03:00Z" }] };
    }
    if (path.includes("/merge_requests/4/pipelines")) {
      return {
        body: [
          { id: 21, iid: 8, sha: "ccc", status: "failed", source: "merge_request_event", created_at: "2026-11-20T02:10:00Z", updated_at: "2026-11-20T02:12:00Z" },
          { id: 20, iid: 7, sha: "bbb", status: "success", source: "push", created_at: "2026-11-20T02:00:00Z" },
        ],
      };
    }
    return { status: 500, body: {} };
  });
  const runs = await gitlabCi(() => "https://gitlab.test", async () => "t").runs("acme/app", "feature", 4);
  assert.deepEqual(runs.map((r) => [r.id, r.number, r.status, r.conclusion, r.trigger, r.durationSeconds]), [
    ["21", 8, "failed", "failed", "change", 120],
    ["20", 7, "passed", null, "branch", 180],
  ]);
});

test("a commit's pipelines are looked up by commit, whichever ref ran them", async (t) => {
  const asked: string[] = [];
  fakeGitLab(t, (path) => {
    asked.push(path);
    if (path.endsWith("/projects/acme%2Fapp/pipelines?sha=ccc&per_page=100&page=1")) {
      return { body: [{ id: 31, iid: 9, sha: "ccc", status: "running", source: "merge_request_event", created_at: "2026-11-20T03:00:00Z" }] };
    }
    return { status: 500, body: {} };
  });
  const runs = await gitlabCi(() => "https://gitlab.test", async () => "t").commitRuns("acme/app", "ccc");
  assert.deepEqual(runs.map((r) => [r.id, r.sha, r.status, r.trigger]), [["31", "ccc", "running", "change"]]);
  assert.equal(asked.length, 1);
});

test("a pipeline's jobs carry their traces; an erased or refused one says why", async (t) => {
  fakeGitLab(t, (path) => {
    if (path.endsWith("/pipelines/21")) return { body: { id: 21, iid: 8, sha: "ccc", status: "failed", source: "push", duration: 120 } };
    if (path.includes("/pipelines/21/jobs")) {
      return {
        body: [
          { id: 1, name: "build", stage: "build", status: "success" },
          { id: 2, name: "test", stage: "test", status: "failed" },
          { id: 3, name: "old", stage: "test", status: "success", erased_at: "2026-11-01T00:00:00Z" },
        ],
      };
    }
    if (path.endsWith("/jobs/1/trace")) return { body: "$ make" };
    if (path.endsWith("/jobs/2/trace")) return { status: 403, body: {} };
    return { status: 500, body: {} };
  });
  const detail = await gitlabCi(() => "https://gitlab.test", async () => "t").run("acme/app", "21");
  assert.equal(detail.run.durationSeconds, 120);
  assert.deepEqual(detail.jobs.map((j) => [j.name, j.status, j.logState, j.log]), [
    ["build / build", "passed", "ok", "$ make"],
    ["test / test", "failed", "denied", null],
    ["test / old", "passed", "expired", null],
  ]);
});

test("a missing GitLab token is named", async () => {
  await assert.rejects(gitlabCi(() => "https://gitlab.test", async () => null).runs("a/b", "main", null), (e: unknown) => e instanceof CiError && e.failure === "no_connection");
});
