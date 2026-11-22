import assert from "node:assert/strict";
import test from "node:test";
import { CiError } from "../../apps/api/src/domain/providers/ci";
import { githubCheck, githubCheckStatus, githubCi, githubRun } from "./ci";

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

test("GitHub reads the default branch head's checks", async (t) => {
  fakeGitHub(t, (path) => {
    if (path === "/repos/acme/app/commits/main") return { body: { sha: "aaa" } };
    if (path.startsWith("/repos/acme/app/commits/aaa/check-runs")) {
      return { body: { check_runs: [{ id: 1, name: "test", status: "completed", conclusion: "failure", started_at: "2026-11-18T12:00:00Z", completed_at: "2026-11-18T12:00:30Z" }] } };
    }
    return { status: 500, body: {} };
  });
  const head = await githubCi(async () => "token").head("acme/app", "main");
  assert.deepEqual([head.branch, head.sha, head.status, head.checks.length], ["main", "aaa", "failed", 1]);
});

test("a branch's runs come from its own workflow runs, a pull request's marked as the change", async (t) => {
  const asked: string[] = [];
  fakeGitHub(t, (path) => {
    asked.push(path);
    if (path === "/repos/acme/app/pulls/412") return { body: { head: { ref: "agent/ci scope", sha: "b37d5f0" } } };
    return {
      body: {
        workflow_runs: [
          { id: 582, name: "Lint", run_number: 582, head_sha: "9fa23c1", status: "in_progress", event: "push", run_started_at: "2026-11-20T02:21:00Z" },
          { id: 579, name: "Test", run_number: 579, head_sha: "b37d5f0", status: "completed", conclusion: "timed_out", event: "pull_request", run_started_at: "2026-11-20T02:05:00Z", updated_at: "2026-11-20T02:15:00Z" },
        ],
      },
    };
  });
  const runs = await githubCi(async () => "token").runs("acme/app", "agent/ci scope", 412);
  // The branch already has the pull request's run for its head commit, so nothing more is read.
  assert.deepEqual(asked.sort(), ["/repos/acme/app/actions/runs?branch=agent%2Fci%20scope&per_page=20", "/repos/acme/app/pulls/412"]);
  assert.deepEqual(runs.map((r) => [r.id, r.status, r.conclusion, r.trigger]), [["582", "running", null, "branch"], ["579", "failed", "timed_out", "change"]]);
  assert.equal(runs[1]?.durationSeconds, 600);
});

test("a pull request's runs are pulled in from its own head when the branch read lacks them", async (t) => {
  const asked: string[] = [];
  fakeGitHub(t, (path) => {
    asked.push(path);
    if (path === "/repos/acme/app/pulls/474") return { body: { head: { ref: "agent/renamed", sha: "c0ffee1" } } };
    if (path === "/repos/acme/app/actions/runs?branch=agent%2Fold&per_page=20") {
      return { body: { workflow_runs: [{ id: 10, name: "CI", head_sha: "aaa1111", status: "completed", conclusion: "success", event: "push", run_started_at: "2026-11-21T10:00:00Z" }] } };
    }
    if (path === "/repos/acme/app/actions/runs?head_sha=c0ffee1&per_page=20") {
      return { body: { workflow_runs: [{ id: 12, name: "CI", head_sha: "c0ffee1", status: "in_progress", event: "pull_request", run_started_at: "2026-11-21T11:30:00Z" }] } };
    }
    if (path === "/repos/acme/app/actions/runs?branch=agent%2Frenamed&per_page=20") {
      return {
        body: {
          workflow_runs: [
            { id: 12, name: "CI", head_sha: "c0ffee1", status: "in_progress", event: "pull_request", run_started_at: "2026-11-21T11:30:00Z" },
            { id: 11, name: "CI", head_sha: "bbb2222", status: "completed", conclusion: "failure", event: "pull_request", run_started_at: "2026-11-21T11:00:00Z" },
          ],
        },
      };
    }
    return { status: 500, body: {} };
  });
  const runs = await githubCi(async () => "token").runs("acme/app", "agent/old", 474);
  assert.deepEqual(runs.map((r) => [r.id, r.sha, r.status, r.trigger]), [
    ["12", "c0ffee1", "running", "change"],
    ["11", "bbb2222", "failed", "change"],
    ["10", "aaa1111", "passed", "branch"],
  ]);
  assert.equal(asked.length, 4);
});

test("a pull request that cannot be read leaves the branch's own runs", async (t) => {
  fakeGitHub(t, (path) => {
    if (path.startsWith("/repos/acme/app/pulls/")) return { status: 404, body: {} };
    return { body: { workflow_runs: [{ id: 5, name: "CI", head_sha: "abc", status: "completed", conclusion: "success", event: "push" }] } };
  });
  const runs = await githubCi(async () => "token").runs("acme/app", "b", 9);
  assert.deepEqual(runs.map((r) => r.id), ["5"]);
});

test("a run's detail has its jobs and steps, and a log that cannot be read says why", async (t) => {
  fakeGitHub(t, (path) => {
    if (path === "/repos/acme/app/actions/runs/581") return { body: { id: 581, name: "Checks", run_number: 581, head_sha: "9fa23c1", status: "completed", conclusion: "failure", event: "push" } };
    if (path.startsWith("/repos/acme/app/actions/runs/581/jobs")) {
      return {
        body: {
          jobs: [
            { id: 1, name: "Build", status: "completed", conclusion: "success", steps: [{ name: "Compile", status: "completed", conclusion: "success" }] },
            { id: 2, name: "Tests", status: "completed", conclusion: "failure", steps: [{ name: "Run suite", status: "completed", conclusion: "failure", started_at: "2026-11-20T02:19:00Z" }] },
            { id: 3, name: "Old", status: "completed", conclusion: "success", steps: [] },
          ],
        },
      };
    }
    if (path === "/repos/acme/app/actions/jobs/1/logs") return { body: "00:00:02 $ cargo build" };
    if (path === "/repos/acme/app/actions/jobs/2/logs") return { status: 403, body: {} };
    return { status: 410, body: {} };
  });
  const detail = await githubCi(async () => "t").run("acme/app", "581");
  assert.equal(detail.run.status, "failed");
  assert.deepEqual(detail.jobs.map((j) => [j.name, j.status, j.logState]), [["Build", "passed", "ok"], ["Tests", "failed", "denied"], ["Old", "passed", "expired"]]);
  assert.equal(detail.jobs[1]?.steps[0]?.status, "failed");
  assert.equal(detail.jobs[0]?.log, "00:00:02 $ cargo build");
});

test("only a finished run that did not succeed names its conclusion", () => {
  assert.equal(githubRun({ status: "completed", conclusion: "success" }).conclusion, null);
  assert.equal(githubRun({ status: "completed", conclusion: "cancelled" }).conclusion, "cancelled");
  assert.equal(githubRun({ status: "queued" }).conclusion, null);
});

test("GitHub without a token is a connection problem, a rejected one says so, and a refused read is denied", async (t) => {
  await assert.rejects(githubCi(async () => null).runs("acme/app", "b", null), (e: unknown) => e instanceof CiError && e.failure === "no_connection");
  fakeGitHub(t, (path) => ({ status: path.includes("denied") ? 403 : 401, body: {} }));
  await assert.rejects(githubCi(async () => "bad").head("acme/app", "main"), (e: unknown) => e instanceof CiError && e.failure === "no_connection");
  await assert.rejects(githubCi(async () => "t").runs("acme/denied", "b", null), (e: unknown) => e instanceof CiError && e.failure === "denied");
});
