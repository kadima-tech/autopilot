import assert from "node:assert/strict";
import test from "node:test";
import type { HarnessInstance, HarnessProfile, HarnessUsage } from "@autopilot/contracts";
import { annotateCredentialReadiness, annotateProfileCredentialStatus, buildHarnessInstances, safeUsage, usageKeyForInstance } from "./harness-instances";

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

test("a profile takes the name and identity of the detected instance it points at", () => {
  const rows = buildHarnessInstances(harness, [instance()], [profile()]);

  assert.equal(rows.length, 1);
  assert.equal(rows[0].id, "rt_local:claude:/Users/me/.claude-work");
  assert.equal(rows[0].name, "Work account");
  assert.equal(rows[0].profileId, "prof_work");
  assert.equal(rows[0].account, "work@example.com");
  assert.equal(rows[0].usage.windows[0].usedPercent, 42);
});

test("a profile inherits the allowance of its own config, not the ambient default", () => {
  const ambient = instance({
    id: "rt_local:claude:/Users/me/.claude",
    name: "Default",
    configPath: "/Users/me/.claude",
    account: "personal@example.com",
    usage: usage({ subscription: "pro", plan: "Claude Pro" }),
  });
  const work = instance({ usage: usage({ subscription: "max", plan: "Claude Max" }) });

  const rows = buildHarnessInstances(harness, [ambient, work], [profile()]);

  assert.equal(rows.length, 1);
  assert.equal(rows[0].id, "rt_local:claude:/Users/me/.claude-work");
  assert.equal(rows[0].account, "work@example.com");
  assert.equal(rows[0].usage.plan, "Claude Max");
});

test("an imported config the runtime has not reported still appears, without inventing usage", () => {
  const rows = buildHarnessInstances(harness, [], [profile({ sourcePath: "/Users/me/.claude-old" })]);

  // Only the enabled instance is shown; the ambient row is not an enabled config.
  assert.equal(rows.length, 1);
  assert.equal(rows[0].profileId, "prof_work");
  assert.equal(rows[0].configPath, "/Users/me/.claude-old");
  assert.equal(rows[0].usage.status, "unavailable");
  assert.equal(rows[0].usage.windows.length, 0);
});

test("a settings-only profile shows the ambient account's plan and allowance", () => {
  const ambient = instance({
    id: "rt_local:claude:/Users/me/.claude",
    name: "Default",
    configPath: "/Users/me/.claude",
    account: "personal@example.com",
    usage: usage({ subscription: "pro", plan: "Claude Pro" }),
  });
  const settingsOnly = profile({
    id: "prof_fast",
    name: "Fast mode",
    sourcePath: null,
    fileCount: 0,
  });

  const rows = buildHarnessInstances(harness, [ambient], [settingsOnly]);

  assert.equal(rows.length, 1);
  assert.equal(rows[0].name, "Fast mode");
  assert.equal(rows[0].profileId, "prof_fast");
  assert.equal(rows[0].account, "personal@example.com");
  assert.equal(rows[0].usage.plan, "Claude Pro");
});

test("unimported detected configs are hidden once an instance is enabled", () => {
  const personal = instance({
    id: "rt_local:claude:/Users/me/.claude",
    name: "Default",
    configPath: "/Users/me/.claude",
    account: "personal@example.com",
  });
  const work = instance({ id: "rt_local:claude:/Users/me/.claude-work" });

  const rows = buildHarnessInstances(harness, [personal, work], [profile()]);

  assert.equal(rows.length, 1);
  assert.equal(rows[0].id, "rt_local:claude:/Users/me/.claude-work");
  assert.equal(rows[0].profileId, "prof_work");
});

test("with no enabled instances every detected config stays visible", () => {
  const personal = instance({
    id: "rt_local:claude:/Users/me/.claude",
    name: "Default",
    configPath: "/Users/me/.claude",
  });
  const work = instance({ id: "rt_local:claude:/Users/me/.claude-work" });

  const rows = buildHarnessInstances(harness, [personal, work], []);

  assert.deepEqual(
    rows.map((row) => row.id),
    ["rt_local:claude:/Users/me/.claude", "rt_local:claude:/Users/me/.claude-work"],
  );
});

test("an installed harness with no instance report keeps a labelled default row", () => {
  const rows = buildHarnessInstances(harness, [], []);

  assert.equal(rows.length, 1);
  assert.equal(rows[0].name, "Default");
  assert.equal(rows[0].usage.status, "unavailable");
});

test("instances from another harness are ignored and malformed usage is coerced", () => {
  const rows = buildHarnessInstances(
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
