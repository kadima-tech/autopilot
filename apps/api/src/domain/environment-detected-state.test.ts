import assert from "node:assert/strict";
import test from "node:test";
import { EnvironmentService } from "./environments";
import { RepositoryEnvironments } from "./environment-repository";
import { setForges } from "./providers";
import type { RepoProvider } from "./providers";
import type { DeploymentSignals, DeploymentSource } from "./providers/deployments";
import { openMemoryDb } from "../db/testing";

const NOW = Date.parse("2026-11-13T12:00:00.000Z");
const DEPLOYED_SHA = "d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3";
const NEWER_SHA = "e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4";

const SIGNALS: DeploymentSignals = {
  defaultBranch: "main",
  branches: ["main"],
  environments: ["production"],
  deployments: [
    { environment: "production", sha: DEPLOYED_SHA, ref: "main", state: "success", createdAt: "2026-11-13T11:00:00.000Z", url: "https://app.test" },
  ],
  workflows: [],
  tags: [],
  releases: [],
  configFiles: [],
};

function forge(signals: DeploymentSignals, calls: string[] = []): RepoProvider {
  const source: DeploymentSource = {
    async signals() {
      calls.push("signals");
      return signals;
    },
    async deployments(_target, environment) {
      calls.push("deployments");
      return signals.deployments.filter((record) => !environment || record.environment === environment);
    },
    async tags() {
      return signals.tags;
    },
    async branchHead() {
      return null;
    },
  };
  return {
    id: "fakeforge",
    label: "Fake forge",
    matchesRemote: (host: string) => host === "git.test",
    deployments: source,
  } as unknown as RepoProvider;
}

async function fixture(signals = SIGNALS) {
  const db = await openMemoryDb();
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one')`);
  await db.rows(
    `insert into repos(id, project_id, name, mirror_path, remote_url) values ('repo1','p1','web','/tmp/m1','https://git.test/acme/web.git')`,
  );
  const calls: string[] = [];
  setForges([forge(signals, calls)]);
  const clock = { now: NOW };
  const service = new EnvironmentService(db, {
    repositories: new RepositoryEnvironments(db, () => clock.now),
    now: () => clock.now,
  });
  return { db, service, calls, clock, close: () => db.close() };
}

async function merged(db: any, id: string, sha: string, at: string) {
  await db.rows(
    `insert into project_tasks(id, project_id, title, status, kind, sort_order, updated_at)
     values ($1, 'p1', $2, 'done', 'feature', 0, $3)`,
    [id, `Feature ${id}`, at],
  );
  await db.rows(
    `insert into workstreams(id, project_id, project_task_id, repo_id, title, branch, status, pr_status, updated_at)
     values ($1, 'p1', $2, 'repo1', $3, $4, 'completed', $5::jsonb, $6)`,
    [`ws_${id}`, id, `Feature ${id}`, `ws/${id}`, JSON.stringify({ merged: true, mergeCommitSha: sha }), at],
  );
}

test("production is detected from the forge and shows a deployed version and state", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const ledger = await f.service.ledger("p1");
  const production = ledger.production!;
  assert.equal(production.provider, "repository");
  assert.equal(production.derived, false);
  assert.equal(production.repositoryName, "web");
  assert.equal(production.detection?.confidence, "high");
  assert.equal(production.detection?.source, "GitHub deployments");
  assert.equal(production.releaseFlow?.readFrom, "deployment");
  assert.equal(production.state.source, "provider");
  assert.equal(production.state.commit, DEPLOYED_SHA);
  assert.equal(production.state.health, "healthy");
  assert.equal(production.url, "https://app.test");
  assert.equal(
    production.blockers.some((blocker) => blocker.key === "unknown"),
    false,
    "the unknown-state blocker is cleared",
  );
});

test("the candidate holds only what the deployed commit does not already contain", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await merged(f.db, "old", DEPLOYED_SHA, "2026-11-13T10:00:00.000Z");
  await merged(f.db, "new", NEWER_SHA, "2026-11-13T11:30:00.000Z");
  const ledger = await f.service.ledger("p1");
  assert.equal(ledger.candidate.commit, NEWER_SHA);
  assert.deepEqual(
    ledger.candidate.features.map((feature) => feature.id),
    ["new"],
  );
  assert.equal(ledger.production?.blockers.length, 0);
});

test("detection runs once per interval and a forced detect runs again", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.service.ledger("p1");
  await f.service.ledger("p1");
  assert.equal(f.calls.filter((call) => call === "signals").length, 1);
  f.clock.now += 11 * 60 * 1000;
  await f.service.ledger("p1");
  assert.equal(f.calls.filter((call) => call === "signals").length, 2);
  const forced = await f.service.detectInventory("p1", { force: true });
  assert.equal(forced.detected, 1);
  assert.equal(f.calls.filter((call) => call === "signals").length, 3);
});

test("a manually configured environment is never overwritten by detection", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const first = await f.service.ledger("p1");
  const declared = await f.service.declare({
    projectId: "p1",
    environmentId: first.production!.id,
    name: "Production",
    kind: "production",
    provider: "none",
    repositoryId: "repo1",
    releaseFlow: { readFrom: "tag", tag: "v*", branch: "main" },
    requiredChecks: [],
    requiredFlags: [],
  });
  assert.equal(declared.ok, true, declared.ok ? undefined : declared.error);
  await f.service.detectInventory("p1", { force: true });
  const production = (await f.service.ledger("p1")).production!;
  assert.equal(production.detection, null);
  assert.equal(production.releaseFlow?.readFrom, "tag");
  assert.equal(production.provider, "repository");
});

test("a release flow needs an application and what its source reads", async (t) => {
  const f = await fixture(SIGNALS);
  t.after(f.close);
  const production = (await f.service.ledger("p1")).production!;
  const base = {
    projectId: "p1",
    environmentId: production.id,
    name: "Production",
    kind: "production" as const,
    provider: "none",
    requiredChecks: [],
    requiredFlags: [],
  };
  const noApp = await f.service.declare({ ...base, repositoryId: null, releaseFlow: { readFrom: "tag", tag: "v*" } });
  assert.equal(noApp.ok, false);
  const noTag = await f.service.declare({ ...base, repositoryId: "repo1", releaseFlow: { readFrom: "tag" } });
  assert.equal(noTag.ok, false);
  const unknownApp = await f.service.declare({ ...base, repositoryId: "nope", releaseFlow: { readFrom: "tag", tag: "v*" } });
  assert.equal(unknownApp.ok, false);
});

test("a forge that fails leaves the placeholder inventory unknown, not invented", async (t) => {
  const f = await fixture();
  t.after(f.close);
  setForges([
    {
      id: "fakeforge",
      label: "Fake",
      matchesRemote: () => true,
      deployments: {
        async signals() {
          throw new Error("rate limited");
        },
      },
    } as unknown as RepoProvider,
  ]);
  const ledger = await f.service.ledger("p1");
  assert.equal(ledger.production?.state.source, "unknown");
  assert.equal(ledger.production?.detection, null);
  const forced = await f.service.detectInventory("p1", { force: true });
  assert.match(forced.errors[0] ?? "", /rate limited/);
});

test("several applications each get their own production environment", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(
    `insert into repos(id, project_id, name, mirror_path, remote_url) values ('repo2','p1','api','/tmp/m2','https://git.test/acme/api.git')`,
  );
  const ledger = await f.service.ledger("p1");
  const names = ledger.environments.filter((env) => env.kind === "production").map((env) => env.name).sort();
  assert.deepEqual(names, ["Production · api", "Production · web"]);
});
