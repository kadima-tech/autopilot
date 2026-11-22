import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { CiStore, LIVE_MS } from "./ci-store";
import { RepositoryCi } from "./repository-ci";
import { CiError, setForges, type CiRun, type CiSource, type RepoProvider } from "./providers";

/** A forge that reports CI and nothing else; the service reads it only through the registry. */
function forge(id: string, label: string, ci: CiSource, matches: string): RepoProvider {
  const getChangeRequest = async (_repo: unknown, number: number) => {
    changeReads += 1;
    return { number, headSha: changeHeadAnswer };
  };
  return { id, label, ciLabel: `${label} CI`, ci, getChangeRequest, matchesRemote: (host: string) => host.includes(matches) } as unknown as RepoProvider;
}

/** How often the fake forge was asked for a change request, and the head it answers. */
let changeReads = 0;
let changeHeadAnswer: string | null = null;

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
/** Commits the fake provider was asked for by commit. */
let commitReads: string[] = [];
/** What the fake provider answers for a commit. */
let commitAnswer: (sha: string) => CiRun[] = () => [];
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
  async commitRuns(_target, sha) {
    commitReads.push(sha);
    return commitAnswer(sha);
  },
  async run(_target, runId) {
    reads += 1;
    return { run: run(runId, "9fa23c1", runId === "live" ? "running" : "failed"), jobs: [] };
  },
};

async function fixture(t: { after(fn: () => void): void }, remote: string | null, store?: CiStore) {
  reads = 0;
  commitReads = [];
  commitAnswer = () => [];
  changeReads = 0;
  changeHeadAnswer = null;
  const db = await openMemoryDb();
  t.after(() => {
    setForges([]);
    void db.close();
  });
  setForges([forge("alpha", "Alpha", passing, "alpha"), forge("beta", "Beta", { ...passing, defaultTarget: (s) => `beta/${s}` }, "beta")]);
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one')`);
  await db.rows(`insert into repos (id, project_id, name, mirror_path, remote_url) values ('r1','p1','app','/tmp/none',$1)`, [remote]);
  await db.rows(`insert into workstreams (id, project_id, title, branch, repo_id, pr_number) values ('ws1','p1','W','agent/w','r1',412)`);
  return new RepositoryCi(db, store);
}

/** A change request as the sync stores it on the workstream, with the head it last saw. */
const storedChange = (headSha: string, headBranch = "agent/renamed") =>
  JSON.stringify({ provider: "alpha", number: 412, url: "https://alpha.example/pr/412", state: "open", merged: false, mergeableState: "clean", headBranch, headSha });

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

test("a project shows each repository's default-branch head", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  const [repo] = await ci.project("p1");
  assert.deepEqual([repo?.repositoryId, repo?.branch, repo?.state, repo?.scope?.sha], ["r1", "main", "ok", "a017fe2"]);
  assert.deepEqual(await ci.project("unknown"), []);
});

test("the change request's head is looked up by commit, so its runs show though the branch's history lacks them", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  await ci["db"].rows(`update workstreams set pr_status = $1::jsonb, head_sha = 'b0b0b0b' where id = 'ws1'`, [storedChange("c0ffee1")]);
  commitAnswer = (sha) => (sha === "c0ffee1" ? [{ ...run("590", "c0ffee1", "running"), startedAt: "2026-11-21T11:30:00Z", trigger: "change" as const }] : []);
  const view = await ci.view("ws1");
  assert.deepEqual(view.commits, ["c0ffee1", "b0b0b0b"]);
  assert.deepEqual(commitReads, ["c0ffee1", "b0b0b0b"]);
  assert.deepEqual(view.runs.map((r) => r.id), ["590", "582", "581", "580"]);
});

test("a commit the control plane holds is not asked for again: a finished one at all, a running one for a while", async (t) => {
  let now = 1_000_000;
  const ci = await fixture(t, "https://alpha.example/acme/app.git", new CiStore(() => now));
  await ci["db"].rows(`update workstreams set pr_status = $1::jsonb where id = 'ws1'`, [storedChange("d00d")]);
  let status: "running" | "passed" = "running";
  commitAnswer = () => [run("600", "d00d", status)];
  await ci.view("ws1");
  await ci.view("ws1");
  assert.equal(commitReads.length, 1, "a running commit is reused within the live window");
  now += LIVE_MS;
  status = "passed";
  assert.equal((await ci.view("ws1")).runs.find((r) => r.id === "600")?.status, "passed");
  assert.equal(commitReads.length, 2, "past the live window the provider is asked again");
  now += LIVE_MS * 100;
  await ci.view("ws1");
  assert.equal(commitReads.length, 2, "a finished commit is held");
});

test("the history's live answer wins over what is held, and a re-run reopens a finished commit", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  await ci["db"].rows(`update workstreams set pr_status = $1::jsonb where id = 'ws1'`, [storedChange("9fa23c1")]);
  commitAnswer = () => [run("582", "9fa23c1", "passed"), run("581", "9fa23c1", "failed", "timed_out")];
  const view = await ci.view("ws1");
  // The history lists 582 as running now; that is what is shown.
  assert.equal(view.runs.find((r) => r.id === "582")?.status, "running");
  assert.equal(view.runs.filter((r) => r.id === "582").length, 1);
  await ci.view("ws1");
  assert.equal(commitReads.length, 2, "a commit the live history shows running is read again");
});

test("a finished run's detail is held; a running one is read again once the live window passes", async (t) => {
  let now = 1_000_000;
  const ci = await fixture(t, "https://alpha.example/acme/app.git", new CiStore(() => now));
  await ci.run("ws1", "581");
  await ci.run("ws1", "581");
  assert.equal(reads, 1);
  await ci.run("ws1", "live");
  now += LIVE_MS;
  await ci.run("ws1", "live");
  assert.equal(reads, 3);
});

test("a change request whose head was never stored is asked of the forge, and that head is held for a while", async (t) => {
  let now = 1_000_000;
  const ci = await fixture(t, "https://alpha.example/acme/app.git", new CiStore(() => now));
  changeHeadAnswer = "feed123";
  commitAnswer = (sha) => (sha === "feed123" ? [run("610", "feed123", "passed")] : []);
  const view = await ci.view("ws1");
  assert.deepEqual(view.commits, ["feed123"]);
  assert.ok(view.runs.some((r) => r.id === "610"));
  await ci.view("ws1");
  assert.equal(changeReads, 1, "the head is reused within the live window");
  now += LIVE_MS;
  await ci.view("ws1");
  assert.equal(changeReads, 2, "a push may have moved it, so it is asked again");
});

test("a stored change head is used as is, and a forge that cannot answer leaves the branch's history", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  await ci["db"].rows(`update workstreams set pr_status = $1::jsonb where id = 'ws1'`, [storedChange("c0ffee1")]);
  await ci.view("ws1");
  assert.equal(changeReads, 0);
  await ci["db"].rows(`update workstreams set pr_status = null where id = 'ws1'`);
  changeHeadAnswer = null;
  const view = await ci.view("ws1");
  assert.equal(view.state, "ok");
  assert.deepEqual(view.commits, []);
  assert.deepEqual(view.runs.map((r) => r.id), ["582", "581", "580"]);
});
