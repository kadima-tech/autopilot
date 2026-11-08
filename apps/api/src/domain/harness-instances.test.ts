import assert from "node:assert/strict";
import test from "node:test";
import type { HarnessInstance, HarnessProfile, HarnessUsage } from "@autopilot/contracts";
import { buildHarnessInstances, safeUsage } from "./harness-instances";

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

test("an imported config the runtime has not reported still appears, without inventing usage", () => {
  const rows = buildHarnessInstances(harness, [], [profile({ sourcePath: "/Users/me/.claude-old" })]);

  // The ambient row remains, and the imported config is added next to it.
  assert.equal(rows.length, 2);
  assert.equal(rows[0].name, "Default");
  assert.equal(rows[1].profileId, "prof_work");
  assert.equal(rows[1].configPath, "/Users/me/.claude-old");
  assert.equal(rows[1].usage.status, "unavailable");
  assert.equal(rows[1].usage.windows.length, 0);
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

  assert.equal(rows.length, 2);
  assert.equal(rows[0].name, "Default");
  assert.equal(rows[1].name, "Fast mode");
  assert.equal(rows[1].profileId, "prof_fast");
  assert.equal(rows[1].account, "personal@example.com");
  assert.equal(rows[1].usage.plan, "Claude Pro");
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
