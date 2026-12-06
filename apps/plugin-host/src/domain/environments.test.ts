import assert from "node:assert/strict";
import test from "node:test";
import type { EnvironmentObservation } from "./environments";
import { EnvironmentService } from "./environments";
import { openMemoryDb } from "../db/testing";

const NOW = Date.parse("2026-11-13T12:00:00.000Z");

class FakeProvider {
  readonly id = "test";
  calls = 0;
  observation: EnvironmentObservation | null = null;
  async observe(): Promise<EnvironmentObservation | null> {
    this.calls += 1;
    return this.observation;
  }
}

class FakeExecutor {
  readonly id = "test";
  calls: Array<{ version: string; commit: string | null; triggeredBy: string }> = [];
  outcome: { ok: true; message?: string; observation?: EnvironmentObservation } | { ok: false; message: string } = {
    ok: true,
    message: "Deployed",
  };
  async execute(input: { version: string; commit: string | null; triggeredBy: string }) {
    this.calls.push({ version: input.version, commit: input.commit, triggeredBy: input.triggeredBy });
    return this.outcome;
  }
}

async function fixture() {
  const db = await openMemoryDb();
  await db.rows(
    `insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`,
  );
  const clock = { now: NOW };
  const provider = new FakeProvider();
  const executor = new FakeExecutor();
  const service = new EnvironmentService(db, {
    providers: [provider],
    executor,
    now: () => clock.now,
  });
  return { db, clock, provider, executor, service, close: () => db.close() };
}

/** A done feature, a merged workstream and, optionally, a pending design. */
async function mergedFeature(
  db: any,
  input: {
    id?: string;
    status?: string;
    design?: boolean;
    sha?: string;
    at?: string;
  } = {},
) {
  const id = input.id ?? "ptask_feature";
  const at = input.at ?? new Date(NOW - 60 * 60 * 1000).toISOString();
  await db.rows(
    `insert into project_tasks(id, project_id, title, status, kind, sort_order, updated_at)
     values ($1, 'p1', $2, $3, 'feature', 0, $4)`,
    [id, `Feature ${id}`, input.status ?? "done", at],
  );
  if (input.design) {
    await db.rows(
      `insert into project_tasks(id, project_id, title, status, kind, design_for_task_id, sort_order)
       values ('ptask_design', 'p1', 'Design the feature', 'in_progress', 'design', $1, 1)`,
      [id],
    );
    await db.rows(
      `insert into design_reviews(id, project_id, project_task_id, design_for_task_id, title, brief, mode, status, stage)
       values ('dreview_1', 'p1', 'ptask_design', $1, 'Design the feature', 'Brief', 'annotated-spec', 'in_progress', 'brief')`,
      [id],
    );
  }
  await db.rows(
    `insert into workstreams(id, project_id, project_task_id, title, branch, status, pr_status, updated_at)
     values ($1, 'p1', $2, $3, $4, 'completed', $5::jsonb, $6)`,
    [
      `ws_${id}`,
      id,
      `Feature ${id}`,
      `ws/${id}`,
      JSON.stringify({
        provider: "github",
        number: 1,
        url: "https://example.test/pr/1",
        state: "merged",
        merged: true,
        mergeable: true,
        mergeableState: "merged",
        headSha: input.sha ?? "1111111111111111111111111111111111111111",
        mergeCommitSha: input.sha ?? "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0",
      }),
      at,
    ],
  );
  return { id, at, sha: input.sha ?? "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0" };
}

async function production(service: EnvironmentService, db: any, requirements: {
  checks?: Array<{ key: string; label: string }>;
  flags?: Array<{ key: string; label: string }>;
} = {}) {
  const ledger = await service.ledger("p1");
  const env = ledger.production!;
  const declared = await service.declare({
    projectId: "p1",
    environmentId: env.id,
    name: env.name,
    kind: "production",
    provider: "test",
    protected: true,
    requiredChecks: requirements.checks ?? [],
    requiredFlags: requirements.flags ?? [],
  });
  assert.equal(declared.ok, true, declared.ok ? undefined : declared.error);
  return declared.ok ? declared.environment : env;
}

const readyObservation: EnvironmentObservation = {
  health: "healthy",
  version: "1.4.0",
  commit: "0ddba11c0ffee000",
  deployedAt: new Date(NOW - 2 * 60 * 60 * 1000).toISOString(),
  checkedAt: new Date(NOW - 60 * 1000).toISOString(),
  checks: [{ key: "health", label: "Health check", state: "passed" }],
  flags: [{ key: "new-checkout", label: "New checkout", enabled: true }],
};

test("a project derives an inventory and can declare more environments", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const derived = await f.service.ledger("p1");
  assert.deepEqual(
    derived.environments.map((env) => [env.name, env.kind, env.derived]),
    [
      ["Production", "production", true],
      ["Preview", "preview", true],
    ],
  );
  assert.equal(derived.production?.protected, true);
  assert.equal(derived.environments[1].protected, false);

  const declared = await f.service.declare({
    projectId: "p1",
    name: "Staging",
    kind: "staging",
    url: "https://staging.example.test",
    provider: "none",
    requiredChecks: [{ key: "smoke", label: "Smoke tests" }],
    requiredFlags: [],
  });
  assert.equal(declared.ok, true, declared.ok ? undefined : declared.error);
  if (!declared.ok) return;
  assert.equal(declared.environment.name, "Staging");
  assert.equal(declared.environment.derived, false);
  assert.deepEqual(declared.environment.requiredChecks, [
    { key: "smoke", label: "Smoke tests" },
  ]);

  const duplicate = await f.service.declare({
    projectId: "p1",
    name: "Staging",
    kind: "staging",
    provider: "none",
    requiredChecks: [],
    requiredFlags: [],
  });
  assert.equal(duplicate.ok, false);
  assert.match(duplicate.ok ? "" : duplicate.error, /already exists/i);

  const edited = await f.service.declare({
    projectId: "p1",
    environmentId: declared.environment.id,
    name: "Staging",
    kind: "staging",
    provider: "none",
    requiredChecks: [{ key: "smoke", label: "Smoke tests" }],
    requiredFlags: [{ key: "checkout", label: "Checkout v2" }],
  });
  assert.equal(edited.ok, true, edited.ok ? undefined : edited.error);
  if (edited.ok) assert.equal(edited.environment.requiredFlags.length, 1);

  // Every project has its own inventory; pretending one project's environments
  // are another's is exactly the kind of invented state this surface avoids.
  const other = await f.service.ledger("p2");
  assert.equal(other.environments.every((env) => env.projectId === "p2"), true);
});

test("provider state is shown, then kept as an honest last-known reading", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await production(f.service, f.db);
  f.provider.observation = readyObservation;

  const first = await f.service.ledger("p1");
  const env = first.production!;
  assert.equal(env.state.source, "provider");
  assert.equal(env.state.health, "healthy");
  assert.equal(env.state.version, "1.4.0");
  assert.equal(env.state.commit, "0ddba11c0ffee000");
  assert.equal(env.state.stale, false);
  assert.equal(env.blockers.some((blocker) => blocker.kind === "state"), false);

  f.provider.observation = null;
  f.clock.now += 60 * 1000;
  const cached = await f.service.ledger("p1");
  assert.equal(cached.production?.state.source, "last-known");
  assert.equal(cached.production?.state.stale, false);
  assert.equal(cached.production?.state.version, "1.4.0");

  f.clock.now += 30 * 60 * 1000;
  const stale = await f.service.ledger("p1");
  assert.equal(stale.production?.state.stale, true);
  assert.equal(
    stale.production?.blockers.some(
      (blocker) => blocker.kind === "state" && blocker.key === "stale",
    ),
    true,
  );
});

test("an environment nobody has observed is unknown, never healthy", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const ledger = await f.service.ledger("p1");
  const env = ledger.production!;
  assert.equal(env.state.source, "unknown");
  assert.equal(env.state.health, "unknown");
  assert.equal(env.state.version, null);
  assert.equal(env.state.checkedAt, null);
  assert.equal(
    env.blockers.some((blocker) => blocker.kind === "state" && blocker.key === "unknown"),
    true,
  );
  assert.equal(ledger.candidate.version, null);
  assert.equal(
    env.blockers.some((blocker) => blocker.kind === "candidate"),
    true,
  );
});

test("blockers name a failed check, a disabled flag and a dependent feature", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await production(f.service, f.db, {
    checks: [{ key: "smoke", label: "Smoke tests" }],
    flags: [{ key: "new-checkout", label: "New checkout" }],
  });
  f.provider.observation = {
    ...readyObservation,
    checks: [{ key: "smoke", label: "Smoke tests", state: "failed", detail: "2 specs failed" }],
    flags: [{ key: "new-checkout", label: "New checkout", enabled: false }],
  };
  await mergedFeature(f.db, { design: true });

  const ledger = await f.service.ledger("p1");
  const blockers = ledger.production!.blockers;
  assert.deepEqual(
    blockers.map((blocker) => [blocker.kind, blocker.key]),
    [
      ["check", "smoke"],
      ["flag", "new-checkout"],
      ["dependent_feature", "ptask_feature"],
    ],
  );
  assert.match(blockers[0].label, /Smoke tests has not passed/);
  assert.match(blockers[1].label, /New checkout is off/);
  assert.match(blockers[2].label, /still depends on/);
  assert.equal(ledger.candidate.version, "a1b2c3d");
});

test("a feature that is merged but not done cannot ship independently", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await production(f.service, f.db);
  f.provider.observation = readyObservation;
  await mergedFeature(f.db, { status: "in_review" });

  const ledger = await f.service.ledger("p1");
  const blocker = ledger.production!.blockers.find(
    (entry) => entry.kind === "dependent_feature",
  );
  assert.ok(blocker);
  assert.match(blocker!.label, /is not done/);
  assert.match(blocker!.detail, /still in_review/);
});

test("release confirmation must name the environment and the version", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await production(f.service, f.db);
  f.provider.observation = readyObservation;
  await mergedFeature(f.db);

  const ledger = await f.service.ledger("p1");
  assert.equal(ledger.production?.blockers.length, 0);
  assert.equal(ledger.candidate.version, "a1b2c3d");

  const base = {
    projectId: "p1",
    environmentId: ledger.production!.id,
    version: "a1b2c3d",
    commit: "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0",
    confirm: true as const,
    confirmEnvironment: "Production",
    confirmVersion: "a1b2c3d",
    actorId: "alice",
  };

  const wrongEnvironment = await f.service.release({
    ...base,
    confirmEnvironment: "production",
  });
  assert.equal(wrongEnvironment.ok, false);
  if (!wrongEnvironment.ok) assert.match(wrongEnvironment.error, /environment name/i);

  const wrongVersion = await f.service.release({ ...base, confirmVersion: "v1.4.0" });
  assert.equal(wrongVersion.ok, false);
  if (!wrongVersion.ok) assert.match(wrongVersion.error, /version/i);

  const unconfirmed = await f.service.release({ ...base, confirm: false as any });
  assert.equal(unconfirmed.ok, false);
  if (!unconfirmed.ok) assert.match(unconfirmed.error, /confirm the release/i);

  const changed = await f.service.release({ ...base, version: "deadbee" });
  assert.equal(changed.ok, false);
  if (!changed.ok) assert.match(changed.error, /candidate changed/i);

  const rows = await f.db.rows(`select * from environment_releases where project_id = 'p1'`);
  assert.equal(rows.length, 0, "a refused confirmation is not recorded as a release");
  assert.equal(f.executor.calls.length, 0);
});

test("a successful release records who triggered it and what it deployed", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await production(f.service, f.db);
  f.provider.observation = readyObservation;
  await mergedFeature(f.db);

  const before = await f.service.ledger("p1");
  const result = await f.service.release({
    projectId: "p1",
    environmentId: before.production!.id,
    version: before.candidate.version!,
    commit: before.candidate.commit!,
    confirm: true,
    confirmEnvironment: "Production",
    confirmVersion: before.candidate.version!,
    actorId: "alice",
  });
  assert.equal(result.ok, true, result.ok ? undefined : result.error);
  if (!result.ok) return;
  assert.equal(result.release.status, "succeeded");
  assert.equal(result.release.triggeredBy, "alice");
  assert.equal(result.release.version, "a1b2c3d");
  assert.equal(f.executor.calls.length, 1);
  assert.deepEqual(f.executor.calls[0], {
    version: "a1b2c3d",
    commit: "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0",
    triggeredBy: "alice",
  });

  // The provider is still reporting 1.4.0 in this fake; a real provider would
  // report the deployed candidate on its next observation.
  f.provider.observation = {
    ...readyObservation,
    version: "a1b2c3d",
    commit: "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0",
  };
  const after = await f.service.ledger("p1");
  assert.equal(after.releases[0].status, "succeeded");
  assert.equal(after.production?.state.version, "a1b2c3d");
  assert.equal(after.production?.state.source, "provider");
  // The merge is covered now, so a second click cannot re-release the same
  // candidate by accident.
  assert.equal(after.candidate.version, null);
});

test("a failed release keeps the previous state visible and explains why", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await production(f.service, f.db);
  f.provider.observation = readyObservation;
  await mergedFeature(f.db);
  const before = await f.service.ledger("p1");
  const previous = before.production!.state;

  f.executor.outcome = {
    ok: false,
    message: "The deploy target refused the release (403).",
  };
  const result = await f.service.release({
    projectId: "p1",
    environmentId: before.production!.id,
    version: before.candidate.version!,
    commit: before.candidate.commit!,
    confirm: true,
    confirmEnvironment: "Production",
    confirmVersion: before.candidate.version!,
    actorId: "alice",
  });
  assert.equal(result.ok, false);
  if (!result.ok) {
    assert.match(result.error, /403/);
    assert.equal(result.release?.status, "failed");
    assert.match(result.release?.message ?? "", /403/);
  }

  const after = await f.service.ledger("p1");
  assert.equal(after.production?.state.version, previous.version);
  assert.equal(after.production?.state.commit, previous.commit);
  assert.equal(after.releases[0].status, "failed");
});

test("a blocked release is recorded, names its blockers and changes no state", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await production(f.service, f.db, {
    checks: [{ key: "smoke", label: "Smoke tests" }],
  });
  f.provider.observation = {
    ...readyObservation,
    checks: [{ key: "smoke", label: "Smoke tests", state: "pending" }],
  };
  await mergedFeature(f.db);
  const before = await f.service.ledger("p1");

  const result = await f.service.release({
    projectId: "p1",
    environmentId: before.production!.id,
    version: before.candidate.version!,
    commit: before.candidate.commit!,
    confirm: true,
    confirmEnvironment: "Production",
    confirmVersion: before.candidate.version!,
    actorId: "alice",
  });
  assert.equal(result.ok, false);
  if (!result.ok) {
    assert.match(result.error, /Release blocked/);
    assert.equal(result.release?.status, "blocked");
    assert.equal(result.blockers?.[0].kind, "check");
  }
  assert.equal(f.executor.calls.length, 0, "a blocked release is never sent");

  const after = await f.service.ledger("p1");
  assert.equal(after.production?.state.version, "1.4.0");
  assert.equal(after.production?.state.checks[0].state, "pending");
  assert.equal(after.releases[0].status, "blocked");
});
