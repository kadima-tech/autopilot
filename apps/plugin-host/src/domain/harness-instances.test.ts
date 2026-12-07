import assert from "node:assert/strict";
import test from "node:test";
import type { HarnessInstance, HarnessProfile, HarnessUsage } from "@autopilot/contracts";
import {
  annotateCredentialReadiness,
  annotateProfileCredentialStatus,
  buildHarnessInstances,
  offlineUsage,
  preferredUsage,
  safeUsage,
  unavailableUsage,
  usageKeyForInstance,
} from "./harness-instances";

const harness = { id: "claude", name: "Claude Code", installed: true, runtimeId: "rt_local" };

function usage(overrides: Partial<HarnessUsage> = {}): HarnessUsage {
  return {
    status: "ok",
    allowance: "windowed",
    subscription: "max",
    plan: "Claude Max",
    windows: [
      {
        key: "five_hour",
        label: "5-hour window",
        usedPercent: 42,
        resetsAt: "2026-06-02T08:30:00.000Z",
        windowSeconds: 18000,
        remaining: null,
        limit: null,
        unit: null,
      },
    ],
    stale: false,
    detail: null,
    fetchedAt: "2026-06-02T08:05:00.000Z",
    ...overrides,
  };
}

function instance(overrides: Partial<HarnessInstance> = {}): HarnessInstance {
  return {
    id: "rt_local:claude:/Users/me/.claude-work",
    harnessId: "claude",
    runtimeId: "rt_local",
    name: "work",
    account: "work@example.com",
    configPath: "/Users/me/.claude-work",
    profileId: null,
    usage: usage(),
    ...overrides,
  };
}

function profile(overrides: Partial<HarnessProfile> = {}): HarnessProfile {
  return {
    id: "prof_work",
    harnessId: "claude",
    name: "Work account",
    sourcePath: "/Users/me/.claude-work",
    configDirEnv: "CLAUDE_CONFIG_DIR",
    fileCount: 3,
    settings: {},
    credentials: [],
    createdAt: "2026-06-01T00:00:00.000Z",
    ...overrides,
  };
}

const vault = { kind: "vault", status: "ready" } as const;
const local = { kind: "local", status: "ready" } as const;

test("only an account with a stored credential is offered; what a machine has is a candidate", () => {
  const ambient = instance({ id: "rt_local:claude", name: "Default", configPath: null, account: "personal@example.com" });
  const work = instance();
  const imported = profile({ account: local });
  const added = profile({ id: "prof_token", name: "Team token", sourcePath: null, account: vault });

  const built = buildHarnessInstances(harness, [work, ambient], [imported, added]);

  assert.deepEqual(built.instances.map((row) => [row.profileId, row.name]), [["prof_token", "Team token"]]);
  // The default sign-in leads, then the folders; an import without a credential is still only a candidate.
  assert.deepEqual(
    built.found.map((row) => [row.id, row.name, row.profileId]),
    [
      ["rt_local:claude", "Default", null],
      ["rt_local:claude:/Users/me/.claude-work", "Work account", "prof_work"],
    ],
  );
});

test("an added account is never given another sign-in's identity or allowance", () => {
  const ambient = instance({
    id: "rt_local:claude",
    name: "Default",
    configPath: null,
    account: "personal@example.com",
    usage: usage({ plan: "Claude Pro" }),
  });
  const added = profile({ id: "prof_token", name: "Team token", sourcePath: null, account: vault });

  const [row] = buildHarnessInstances(harness, [ambient], [added]).instances;

  assert.equal(row?.id, "claude:profile:prof_token");
  assert.equal(row?.account, null);
  assert.equal(row?.usage.status, "unavailable");
  assert.equal(row?.runtimeId, "rt_local");
});

test("an added account shows the allowance a runtime read with its own credential", () => {
  const ambient = instance({ id: "rt_local:claude", name: "Default", configPath: null, usage: usage({ plan: "Claude Pro" }) });
  const added = profile({ id: "prof_token", name: "Team token", sourcePath: null, account: vault });
  const own = usage({ plan: "Claude Max", subscription: null });

  const [row] = buildHarnessInstances(harness, [ambient], [added], new Map([["prof_token", own]])).instances;

  assert.equal(row?.id, "claude:profile:prof_token");
  assert.equal(row?.usage.status, "ok");
  assert.equal(row?.usage.plan, "Claude Max");
  assert.equal(row?.usage.windows[0]?.usedPercent, 42);
});

test("an account read both from its folder and its credential keeps the live reading", () => {
  const work = instance({ usage: unavailableUsage("No Claude sign-in found.") });
  const own = usage({ plan: "Claude Max" });
  const [row] = buildHarnessInstances(harness, [work], [profile({ account: vault })], new Map([["prof_work", own]])).instances;
  assert.equal(row?.usage.plan, "Claude Max");
});

test("a live reading beats a stale one, any reading beats none, and the newer of two alike wins", () => {
  const live = usage({ fetchedAt: "2026-06-02T08:00:00.000Z" });
  const newer = usage({ fetchedAt: "2026-06-02T09:00:00.000Z" });
  const stale = offlineUsage(usage({ fetchedAt: "2026-06-02T10:00:00.000Z" }));
  const none = unavailableUsage("No usage.");
  const failed = { ...none, status: "error" as const };

  assert.equal(stale.stale, true);
  assert.match(stale.detail ?? "", /offline/);
  assert.equal(offlineUsage(none), none);
  assert.equal(preferredUsage(undefined, none), none);
  assert.equal(preferredUsage(stale, live), live);
  assert.equal(preferredUsage(live, stale), live);
  assert.equal(preferredUsage(none, failed), failed);
  assert.equal(preferredUsage(failed, stale), stale);
  assert.equal(preferredUsage(live, newer), newer);
  assert.equal(preferredUsage(newer, live), newer);
});

test("an account set up from a machine's folder keeps that folder's identity and allowance", () => {
  const work = instance({ usage: usage({ plan: "Claude Max" }) });
  const built = buildHarnessInstances(harness, [work], [profile({ account: vault })]);

  assert.equal(built.found.length, 0);
  assert.equal(built.instances.length, 1);
  assert.equal(built.instances[0]?.id, "rt_local:claude:/Users/me/.claude-work");
  assert.equal(built.instances[0]?.name, "Work account");
  assert.equal(built.instances[0]?.account, "work@example.com");
  assert.equal(built.instances[0]?.usage.plan, "Claude Max");
});

test("an account that needs attention, or a profile with no credential, is not offered", () => {
  const profiles = [
    profile({ id: "a", sourcePath: null, account: { kind: "broker", status: "needs_reconnect" } }),
    profile({ id: "b", sourcePath: null, account: { kind: "broker", status: "revoked" } }),
    profile({ id: "c", sourcePath: null, account: { kind: "local", status: "no_credential" } }),
    profile({ id: "d", sourcePath: null }),
  ];
  assert.deepEqual(buildHarnessInstances(harness, [], profiles), { instances: [], found: [] });
});

test("instances from another harness are ignored and malformed usage is coerced", () => {
  const { found: rows } = buildHarnessInstances(
    harness,
    [
      instance({ id: "other", harnessId: "codex" }),
      instance({
        id: "rt_local:claude:bad",
        usage: {
          status: "ok",
          allowance: "weekly",
          subscription: null,
          plan: null,
          windows: [
            {
              key: "seven_day",
              label: "Weekly",
              usedPercent: 130,
              resetsAt: null,
              windowSeconds: 604800,
              remaining: null,
              limit: null,
              unit: null,
            },
            { bad: true },
          ],
          stale: false,
          detail: null,
          fetchedAt: null,
        } as unknown as HarnessUsage,
      }),
    ],
    [],
  );

  assert.equal(rows.length, 1);
  assert.equal(rows[0].id, "rt_local:claude:bad");
  assert.equal(rows[0].usage.windows.length, 1);
  assert.equal(rows[0].usage.windows[0].usedPercent, 100);
});

test("safeUsage falls back rather than trusting arbitrary JSON", () => {
  const result = safeUsage({ status: "weird", allowance: "nope", windows: "not-an-array" });

  assert.equal(result.status, "unavailable");
  assert.equal(result.allowance, "unknown");
  assert.deepEqual(result.windows, []);
});

test("a credential profile keys its allowance by profile across runtimes and reports readiness", () => {
  const attached = profile({
    credentials: [{ kind: "claude_code_oauth_token", envVar: "CLAUDE_CODE_OAUTH_TOKEN", createdAt: "2026-06-01T00:00:00.000Z" }],
  });
  const rows = [
    instance({ profileId: "prof_work" }),
    instance({ id: "rt_2:claude:/Users/me/.claude-work", runtimeId: "rt_2", account: "work@example.com", profileId: "prof_work" }),
  ];
  const annotated = annotateCredentialReadiness(
    rows,
    [attached],
    new Map([["rt_2", { prof_work: { ready: true, detail: "decrypted" } }]]),
  );
  assert.equal(annotated[0]?.credentialStatus, "unavailable");
  assert.equal(annotated[1]?.credentialStatus, "ready");
  assert.equal(annotated[0]?.usageKey, "credential:prof_work");
  assert.equal(annotated[1]?.usageKey, "credential:prof_work");

  const profiles = annotateProfileCredentialStatus([attached], annotated);
  assert.equal(profiles[0]?.credentialStatus, "ready");
  assert.equal(usageKeyForInstance(instance(), undefined), "account:claude:work@example.com");
});

test("a credential a runtime cannot decrypt is unreadable, not silently unavailable", () => {
  const attached = profile({
    credentials: [{ kind: "claude_code_oauth_token", envVar: "CLAUDE_CODE_OAUTH_TOKEN", createdAt: "2026-06-01T00:00:00.000Z" }],
  });
  const annotated = annotateCredentialReadiness(
    [instance({ profileId: "prof_work" })],
    [attached],
    new Map([["rt_local", { prof_work: { ready: false, detail: "rewrap the vault" } }]]),
  );
  assert.equal(annotated[0]?.credentialStatus, "unreadable");
  assert.equal(annotated[0]?.credentialDetail, "rewrap the vault");
  assert.equal(annotateProfileCredentialStatus([attached], annotated)[0]?.credentialStatus, "unreadable");
});
