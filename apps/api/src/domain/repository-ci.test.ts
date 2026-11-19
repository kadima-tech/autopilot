import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { RepositoryCi } from "./repository-ci";
import { CiError, setForges, type CiSource, type RepoProvider } from "./providers";

/** A forge that reports CI and nothing else; the service reads it only through the registry. */
function forge(id: string, label: string, ci: CiSource, matches: string): RepoProvider {
  return { id, label, ciLabel: `${label} CI`, ci, matchesRemote: (host: string) => host.includes(matches) } as unknown as RepoProvider;
}

const passing: CiSource = {
  async snapshot(target, branch) {
    return {
      denied: ["PR #3"],
      scopes: [
        {
          kind: "default",
          branch,
          sha: "c840ae1",
          status: "failed",
          checks: [{ name: `${target} / test`, status: "failed", startedAt: null, durationSeconds: 161, runId: "804", url: null }],
        },
      ],
    };
  },
  async logs(_target, runId) {
    if (runId === "locked") throw new CiError("logs_denied", "Run logs need additional permission.");
    return { text: "Job exited with status 1", url: null };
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
  await db.rows(`insert into workstreams (id, project_id, title, branch, repo_id) values ('ws1','p1','W','agent/w','r1')`);
  return new RepositoryCi(db);
}

test("with no assignment CI is read from the provider that hosts the code", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  const view = await ci.view("ws1");
  assert.equal(view.state, "ok");
  assert.deepEqual(view.source, { provider: "alpha", label: "Alpha CI", target: "acme/app", assigned: false });
  assert.equal(view.scopes[0]?.checks[0]?.name, "acme/app / test");
  assert.deepEqual(view.denied, ["PR #3"]);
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
  assert.deepEqual(view.scopes, []);
  assert.equal(view.verifiedAt, null);
});

test("a provider that cannot answer is a named state, never results", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  setForges([
    forge("alpha", "Alpha", {
      async snapshot() {
        throw new CiError("no_connection", "Alpha is not connected.");
      },
      async logs() {
        throw new Error("unused");
      },
    }, "alpha"),
  ]);
  const view = await ci.view("ws1");
  assert.equal(view.state, "connection_required");
  assert.equal(view.message, "Alpha is not connected.");
  assert.deepEqual(view.scopes, []);
});

test("assigning needs a provider that reports CI and a target", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  await assert.rejects(ci.assign("ws1", "missing", "x/y"), /does not report CI/);
  await assert.rejects(ci.assign("ws1", "beta", "  "), /CI target/);
});

test("logs come through the assigned provider and say when they are not permitted", async (t) => {
  const ci = await fixture(t, "https://alpha.example/acme/app.git");
  assert.equal((await ci.logs("ws1", "804")).text, "Job exited with status 1");
  await assert.rejects(ci.logs("ws1", "locked"), (err: unknown) => err instanceof CiError && err.failure === "logs_denied");
});
