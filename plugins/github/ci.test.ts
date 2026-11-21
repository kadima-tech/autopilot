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
  let asked = "";
  fakeGitHub(t, (path) => {
    asked = path;
    return {
      body: {
        workflow_runs: [
          { id: 582, name: "Lint", run_number: 582, head_sha: "9fa23c1", status: "in_progress", event: "push", run_started_at: "2026-11-20T02:21:00Z" },
          { id: 579, name: "Test", run_number: 579, head_sha: "b37d5f0", status: "completed", conclusion: "timed_out", event: "pull_request", run_started_at: "2026-11-20T02:05:00Z", updated_at: "2026-11-20T02:15:00Z" },
        ],
      },
    };
  });
  const runs = await githubCi(async () => "token").runs("acme/app", "agent/ci scope", null);
  assert.equal(asked, "/repos/acme/app/actions/runs?branch=agent%2Fci%20scope&per_page=20");
  assert.deepEqual(runs.map((r) => [r.id, r.status, r.conclusion, r.trigger]), [["582", "running", null, "branch"], ["579", "failed", "timed_out", "change"]]);
  assert.equal(runs[1]?.durationSeconds, 600);
});

test("a branch run that already covers the change request does not read the pull request", async (t) => {
  const asked: string[] = [];
  fakeGitHub(t, (path) => {
    asked.push(path);
    return {
      body: {
        workflow_runs: [
          { id: 579, name: "Test", run_number: 579, head_sha: "9fa23c1", status: "completed", conclusion: "success", event: "pull_request", run_started_at: "2026-11-20T02:05:00Z" },
        ],
      },
    };
  });
  const runs = await githubCi(async () => "token").runs("acme/app", "agent/ci scope", 412);
  assert.deepEqual(runs.map((r) => [r.id, r.trigger]), [["579", "change"]]);
  assert.ok(!asked.some((path) => path.includes("/pulls/")));
});

test("a change request's run is pulled in when the branch index misses it", async (t) => {
  const asked: string[] = [];
  fakeGitHub(t, (path) => {
    asked.push(path);
    if (path === "/repos/acme/app/pulls/412") return { body: { head: { ref: "agent/ci scope", sha: "9fa23c1" } } };
    if (path.startsWith("/repos/acme/app/actions/runs?branch=")) return { body: { workflow_runs: [] } };
    if (path.startsWith("/repos/acme/app/actions/runs?head_sha=9fa23c1")) {
      return {
        body: {
          workflow_runs: [
            { id: 579, name: "Test", run_number: 579, head_sha: "9fa23c1", status: "completed", conclusion: "failure", event: "pull_request", run_started_at: "2026-11-20T02:05:00Z" },
          ],
        },
      };
    }
    return { status: 500, body: {} };
  });
  const runs = await githubCi(async () => "token").runs("acme/app", "agent/ci scope", 412);
  assert.deepEqual(runs.map((r) => [r.id, r.trigger]), [["579", "change"]]);
  assert.ok(asked.includes("/repos/acme/app/actions/runs?head_sha=9fa23c1&per_page=20"));
});

test("a change request opened from another head branch is read beside the branch's runs", async (t) => {
  const asked: string[] = [];
  fakeGitHub(t, (path) => {
    asked.push(path);
    if (path === "/repos/acme/app/pulls/412") return { body: { head: { ref: "agent/old", sha: "b37d5f0" } } };
    if (path.includes("branch=agent%2Fci%20scope")) return { body: { workflow_runs: [] } };
    if (path.includes("branch=agent%2Fold")) {
      return {
        body: {
          workflow_runs: [
            { id: 582, name: "Lint", run_number: 582, head_sha: "9fa23c1", status: "in_progress", event: "push", run_started_at: "2026-11-20T02:21:00Z" },
          ],
        },
      };
    }
    if (path.includes("head_sha=b37d5f0")) {
      return {
        body: {
          workflow_runs: [
            { id: 581, name: "Test", run_number: 581, head_sha: "b37d5f0", status: "completed", conclusion: "success", event: "pull_request", run_started_at: "2026-11-20T02:05:00Z" },
          ],
        },
      };
    }
    return { status: 500, body: {} };
  });
  const runs = await githubCi(async () => "token").runs("acme/app", "agent/ci scope", 412);
  assert.deepEqual(runs.map((r) => [r.id, r.trigger]), [["582", "branch"], ["581", "change"]]);
  assert.ok(asked.some((path) => path.includes("branch=agent%2Fold")));
  assert.ok(asked.some((path) => path.includes("head_sha=b37d5f0")));
});

test("a branch's runs still show when the change request cannot be read", async (t) => {
  fakeGitHub(t, (path) => {
    if (path === "/repos/acme/app/pulls/412") return { status: 403, body: {} };
    return {
      body: {
        workflow_runs: [
          { id: 582, name: "Lint", run_number: 582, head_sha: "9fa23c1", status: "in_progress", event: "push", run_started_at: "2026-11-20T02:21:00Z" },
        ],
      },
    };
  });
  const runs = await githubCi(async () => "token").runs("acme/app", "agent/ci scope", 412);
  assert.deepEqual(runs.map((r) => r.id), ["582"]);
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
