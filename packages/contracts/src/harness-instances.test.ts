import assert from "node:assert/strict";
import test from "node:test";
import { harnessInstanceLabel, harnessInstanceOptions, projectHarnessPolicy, type HarnessUsage, type HarnessView } from "./index";

function harness(overrides: Partial<HarnessView>): HarnessView {
  return {
    id: "claude",
    name: "Claude Code",
    installed: true,
    status: "ready",
    path: "/usr/local/bin/claude",
    others: [],
    version: "2.1.0",
    adapter: "claude",
    detail: "",
    homepage: "",
    checkedAt: "2026-11-12T00:00:00.000Z",
    runtimeId: "rt_1",
    configCandidates: [],
    profiles: [],
    instances: [],
    ...overrides,
  } as HarnessView;
}

const usage = { status: "ok", allowance: "windowed", subscription: "max", plan: "Claude Max", windows: [], stale: false, detail: null, fetchedAt: null } as HarnessUsage;

const claude = harness({
  profiles: [
    { id: "prof_work", harnessId: "claude", name: "work", sourcePath: "~/.claude-work", configDirEnv: null, fileCount: 3, settings: {}, credentials: [], createdAt: "" },
    { id: "prof_home", harnessId: "claude", name: "home", sourcePath: "~/.claude-home", configDirEnv: null, fileCount: 2, settings: {}, credentials: [], createdAt: "" },
  ],
  instances: [
    { id: "i1", harnessId: "claude", runtimeId: "rt_1", name: "work", account: "sjaak@kadima.tech", configPath: "~/.claude-work", profileId: "prof_work", usage },
    { id: "i0", harnessId: "claude", runtimeId: "rt_1", name: "ambient", account: "me@example.com", configPath: null, profileId: null, usage },
  ],
});

test("each imported config and the ambient config is an option", () => {
  const options = harnessInstanceOptions([claude, harness({ id: "codex", name: "Codex", adapter: "codex" })], projectHarnessPolicy({}));
  assert.deepEqual(
    options.map((o) => [o.key, harnessInstanceLabel(o)]),
    [
      ["claude:prof_work", "Claude Code · sjaak@kadima.tech"],
      ["claude:prof_home", "Claude Code · home"],
      ["claude", "Claude Code · me@example.com"],
      ["codex", "Codex · ambient config"],
    ],
  );
  assert.equal(options[0].usage?.plan, "Claude Max");
});

test("a project's assigned account comes first and replaces the ambient option", () => {
  const policy = projectHarnessPolicy({ allowedHarnesses: ["claude"], harnessAccounts: { claude: "prof_home" } });
  const options = harnessInstanceOptions([claude, harness({ id: "codex", name: "Codex", adapter: "codex" })], policy);
  assert.deepEqual(options.map((o) => o.key), ["claude:prof_home", "claude:prof_work"]);
  assert.equal(options[0].projectAccount, true);
});

test("harnesses that are not ready are left out", () => {
  assert.deepEqual(harnessInstanceOptions([harness({ status: "missing" as HarnessView["status"] })], projectHarnessPolicy({})), []);
});
