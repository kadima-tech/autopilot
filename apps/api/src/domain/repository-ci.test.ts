import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { RepositoryCi } from "./repository-ci";
import { CiError, setForges, type CiSource, type RepoProvider } from "./providers";

/** A forge that reports CI and nothing else; the service reads it only through the registry. */
function forge(id: string, label: string, ci: CiSource, matches: string): RepoProvider {
  return { id, label, ciLabel: `${label} CI`, ci, matchesRemote: (host: string) => host.includes(matches) } as unknown as RepoProvider;
}

const run = (id: string, sha: string, status: "passed" | "failed" | "running", conclusion: string | null = null) => ({
  id,
  name: "Checks",
  number: Number(id),
  sha,
  status,
  conclusion,
  startedAt: "2026-11-20T02:19:00Z",
  durationSeconds: 166,
  url: null,
  trigger: "branch" as const,
});

let reads = 0;
const passing: CiSource = {
  async head(target, branch) {
    return {
      branch,
      sha: "a017fe2",
      status: "passed",
      checks: [{ name: `${target} / test`, status: "passed", startedAt: null, durationSeconds: 161, runId: "615", url: null }],
    };
  },
  async runs(target, branch, change) {
    reads += 1;
    if (branch === "main") throw new Error("the default branch is never read for a workstream");
    return [run("582", "9fa23c1", "running"), run("581", "9fa23c1", "failed", "timed_out"), run("580", `${target}:${change}`, "passed")];
  },
  async run(_target, runId) {
    return { run: run(runId, "9fa23c1", "failed"), jobs: [] };
  },
};

async function fixture(t: { after(fn: () => void): void }, remote: string | null) {
  const db = await openMemoryDb();
  t.after(() => {
    setForges([]);
    void db.close();
  });
  setForges([forge("alpha", "Alpha", passing, "alpha"), forge("beta", "Beta", { ...passing, defaultTarget: (s) => `beta/${s}` }, "beta")]);
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one')`);
  await db.rows(`insert into repos (id, project_id, name, mirror_path, remote_url) values ('r1','p1','app','/tmp/none',$1)`, [remote]);
  await db.rows(`insert into workstreams (id, project_id, title, branch, repo_id, pr_number) values ('ws1','p1','W','agent/w','r1',412)`);
  return new RepositoryCi(db);
}

test("a workstream's CI is its own branch's runs and its change request's, never the default branch's", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  const view = await ci.view("ws1");
  assert.equal(view.state, "ok");
  assert.deepEqual(view.source, { provider: "alpha", label: "Alpha CI", target: "acme/app", assigned: false });
  assert.equal(view.branch, "agent/w");
  assert.equal(view.change, 412);
  assert.deepEqual(view.runs.map((r) => r.id), ["582", "581", "580"]);
  assert.equal(view.runs[2]?.sha, "acme/app:412");
  assert.ok(view.verifiedAt);
  assert.deepEqual(view.providers.map((p) => p.id), ["alpha", "beta"]);
});

test("an assignment sends the same surface to another provider, independent of the code host", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  await ci.assign("ws1", "beta", "other/pipeline");
  const view = await ci.view("ws1");
  assert.equal(view.state, "ok");
  assert.deepEqual(view.source, { provider: "beta", label: "Beta CI", target: "other/pipeline", assigned: true });
  assert.equal(view.host, "Alpha");
  await ci.assign("ws1", null, null);
  assert.equal((await ci.view("ws1")).source?.provider, "alpha");
});

test("a repository nobody reports CI for is unconfigured, with no results", async (t) => {
  const ci = await fixture(t, "https://elsewhere.example/acme/app.git");
  const view = await ci.view("ws1");
  assert.equal(view.state, "unconfigured");
  assert.deepEqual(view.runs, []);
  assert.equal(view.verifiedAt, null);
});

test("a provider that cannot answer is a named state, never results", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  const refusing = (failure: "no_connection" | "denied") => ({
    ...passing,
    async runs(): Promise<never> {
      throw new CiError(failure, `Alpha said ${failure}.`);
    },
  });
  setForges([forge("alpha", "Alpha", refusing("no_connection"), "alpha")]);
  const view = await ci.view("ws1");
  assert.equal(view.state, "connection_required");
  assert.equal(view.message, "Alpha said no_connection.");
  assert.deepEqual(view.runs, []);
  setForges([forge("alpha", "Alpha", refusing("denied"), "alpha")]);
  assert.equal((await ci.view("ws1")).state, "denied");
});

test("a workstream with no branch yet reads no runs", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  reads = 0;
  await ci["db"].rows(`update workstreams set branch = '' where id = 'ws1'`);
  const view = await ci.view("ws1");
  assert.deepEqual([view.state, view.branch, view.runs.length, reads], ["ok", "", 0, 0]);
});

test("assigning needs a provider that reports CI and a target", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  await assert.rejects(ci.assign("ws1", "missing", "x/y"), /does not report CI/);
  await assert.rejects(ci.assign("ws1", "beta", "  "), /CI target/);
});

test("a run opens through the assigned provider", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  assert.equal((await ci.run("ws1", "581")).run.id, "581");
});

test("the selector's summary rolls up the newest commit's runs and reuses a fresh read", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  reads = 0;
  const [summary] = await ci.summaries(["ws1", "ws1", " "]);
  assert.deepEqual([summary?.workstreamId, summary?.state, summary?.status, summary?.conclusion], ["ws1", "ok", "failed", "timed_out"]);
  assert.ok(summary?.verifiedAt);
  await ci.summaries(["ws1"]);
  assert.equal(reads, 1);
  const [missing] = await ci.summaries(["nope"]);
  assert.deepEqual([missing?.state, missing?.status], ["error", null]);
});

test("the selector's summary covers every workstream it was asked for, not only the first batch", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  for (let i = 1; i <= 55; i += 1) {
    await ci["db"].rows(
      `insert into workstreams (id, project_id, title, branch, repo_id, pr_number) values ($1,'p1','W',$2,'r1',412)`,
      [`ws_extra_${i}`, `agent/w${i}`],
    );
  }
  const ids = ["ws1", ...Array.from({ length: 55 }, (_, i) => `ws_extra_${i + 1}`)];
  const summaries = await ci.summaries(ids);
  assert.deepEqual(summaries.map((summary) => summary.workstreamId), ids);
  assert.ok(summaries.every((summary) => summary.state === "ok"));
});

test("a project shows each repository's default-branch head", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  const [repo] = await ci.project("p1");
  assert.deepEqual([repo?.repositoryId, repo?.branch, repo?.state, repo?.scope?.sha], ["r1", "main", "ok", "a017fe2"]);
  assert.deepEqual(await ci.project("unknown"), []);
});
