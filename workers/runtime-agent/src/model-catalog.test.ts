import assert from "node:assert/strict";
import test from "node:test";
import type { DetectedHarness, HarnessInstance } from "@autopilot/contracts";
import { attachModelCatalogs, discoverModelCatalog, parseProviderModels, resetModelCatalogCache } from "./model-catalog";
// Each harness's probes and parsers live in its plugin; these tests cover how
// the worker's discovery drives them.
import { parseAntigravityModels } from "../../../plugins/harness-antigravity/module";
import { claudeAmbientConfigDir, claudeAppStateFile } from "../../../plugins/harness-claude/claude-credentials";
import { parseClaudeCachedModels, parseClaudeCliModels } from "../../../plugins/harness-claude/module";
import { parseGrokModels } from "../../../plugins/harness-grok/module";
import { parseOpencodeModels } from "../../../plugins/harness-opencode/module";

function harness(overrides: Partial<DetectedHarness> = {}): DetectedHarness {
  return {
    id: "opencode",
    name: "OpenCode",
    installed: true,
    status: "ready",
    path: "/usr/local/bin/opencode",
    others: [],
    version: "1.18.0",
    adapter: "opencode",
    detail: "v1.18.0",
    homepage: "https://opencode.ai",
    checkedAt: "2026-06-02T08:00:00.000Z",
    ...overrides,
  };
}

function instance(overrides: Partial<HarnessInstance> = {}): HarnessInstance {
  return {
    id: "rt:opencode:default",
    harnessId: "opencode",
    runtimeId: "rt",
    name: "Default",
    account: null,
    configPath: null,
    profileId: null,
    usage: {
      status: "ok",
      allowance: "unknown",
      subscription: null,
      plan: null,
      windows: [],
      stale: false,
      detail: null,
      fetchedAt: null,
    },
    ...overrides,
  };
}

test("opencode model output becomes a deduped native-id list", () => {
  const models = parseOpencodeModels(`
opencode/big-pickle
anthropic/claude-sonnet-4-5
anthropic/claude-sonnet-4-5
not a model line
  * openai/gpt-5
`);
  assert.deepEqual(models.map((model) => model.id), [
    "opencode/big-pickle",
    "anthropic/claude-sonnet-4-5",
    "openai/gpt-5",
  ]);
});

test("grok marks its reported default without inventing models", () => {
  const models = parseGrokModels(`
You are not authenticated.

Default model: grok-4.6

Available models:
  * grok-4.6 (default)
  - grok-4.5
`);
  assert.deepEqual(models, [
    { id: "grok-4.6", label: "grok-4.6", default: true },
    { id: "grok-4.5", label: "grok-4.5" },
  ]);
});

test("antigravity accepts a bulleted or bare model list", () => {
  const models = parseAntigravityModels(`
Available models
- gemini-3-pro
gemini-3-flash
`);
  assert.deepEqual(models.map((model) => model.id), ["gemini-3-pro", "gemini-3-flash"]);
});

test("provider payloads support data, models and string rows", () => {
  assert.deepEqual(parseProviderModels({ data: [{ id: "a", display_name: "A" }, "b"] }).map((m) => m.id), ["a", "b"]);
  assert.deepEqual(parseProviderModels({ models: [{ id: "c", display_name: "C" }] }), [
    { id: "c", label: "C" },
  ]);
  assert.deepEqual(parseProviderModels({ nope: [] }), []);
});

test("Claude's local cache is only used as a real model source", () => {
  assert.deepEqual(
    parseClaudeCachedModels({
      additionalModelOptionsCache: [
        { value: "claude-fable-5-1[1m]", label: "Fable", description: "Fable 5.1" },
      ],
      modelAccessCache: ["claude-opus-4-6"],
    }),
    [
      { id: "claude-fable-5-1[1m]", label: "Fable 5.1", description: "Fable 5.1" },
      { id: "claude-opus-4-6", label: "claude-opus-4-6" },
    ],
  );
});

test("a non-ready harness reports unavailable instead of an empty success", async () => {
  resetModelCatalogCache();
  const scan = await attachModelCatalogs(
    [harness({ id: "claude", name: "Claude Code", status: "missing", path: null, adapter: "claude" })],
    [],
  );
  assert.equal(scan.catalogs.claude.status, "unavailable");
  assert.equal(scan.catalogs.claude.models.length, 0);
  assert.match(scan.catalogs.claude.detail ?? "", /not installed/i);
});

test("a failed refresh keeps the last known list and marks it stale", async () => {
  resetModelCatalogCache();
  let fail = false;
  const deps = {
    run: async () =>
      fail
        ? { code: 1, stdout: "", stderr: "provider down" }
        : { code: 0, stdout: "opencode/big-pickle\n", stderr: "" },
  };

  const fresh = await discoverModelCatalog(harness(), null, { deps });
  assert.equal(fresh.status, "ok");
  assert.equal(fresh.models[0]?.id, "opencode/big-pickle");
  assert.equal(fresh.stale, false);
  assert.ok(fresh.checkedAt);

  fail = true;
  const stale = await discoverModelCatalog(harness(), null, { force: true, deps });
  assert.equal(stale.status, "error");
  assert.equal(stale.stale, true);
  assert.deepEqual(stale.models.map((model) => model.id), ["opencode/big-pickle"]);
  assert.match(stale.detail ?? "", /may be stale/i);
});

test("an unavailable probe has retryable detail and no credential material", async () => {
  resetModelCatalogCache();
  const result = await discoverModelCatalog(harness(), null, {
    force: true,
    deps: {
      run: async () => ({
        code: 1,
        stdout: "",
        stderr: "Request failed: Authorization: Bearer sk-super-secret-token-1234567890",
      }),
    },
  });
  assert.equal(result.status, "error");
  assert.equal(result.models.length, 0);
  assert.doesNotMatch(result.detail ?? "", /super-secret|Bearer sk-/);
  assert.match(result.detail ?? "", /model command failed/i);
});

test("attachModelCatalogs uses the instance's config directory for discovery", async () => {
  resetModelCatalogCache();
  const seen: string[] = [];
  const scan = await attachModelCatalogs(
    [harness({ id: "claude", name: "Claude Code", adapter: "claude" })],
    [instance({ harnessId: "claude", configPath: "/Users/me/.claude-work", id: "rt:claude:work" })],
    {
      deps: {
        // No credential and no cache, so discovery ends in an explicit
        // unavailable state without pretending Claude has zero models.
        readJson: async (file: string) => {
          seen.push(file);
          return null;
        },
      },
    },
  );
  assert.equal(scan.catalogs.claude.status, "unavailable");
  assert.match(scan.catalogs.claude.detail ?? "", /signed in/i);
  assert.ok(seen.some((file) => file.includes(".claude-work")));
});


test("Claude options from its bootstrap endpoint become a model list", () => {
  assert.deepEqual(
    parseProviderModels({
      additional_model_options: [
        { model: "claude-sonnet-4-6", name: "Sonnet 4.6", description: "Fast" },
        { model: "retired-model", name: "Retired", disabled_reason: "not available" },
      ],
    }),
    [{ id: "claude-sonnet-4-6", label: "Sonnet 4.6", description: "Fast" }],
  );
  // Codex's `debug models` is the raw catalog; its hidden entries are not choices.
  assert.deepEqual(
    parseProviderModels({ models: [{ slug: "gpt-hidden", display_name: "Hidden", visibility: "hide" }] }),
    [],
  );
});

test("Claude's live list comes from the CLI bootstrap endpoint, not /v1/models", async () => {
  resetModelCatalogCache();
  const calls: string[] = [];
  const result = await discoverModelCatalog(
    harness({ id: "claude", name: "Claude Code", adapter: "claude" }),
    "/Users/me/.claude-work",
    {
      force: true,
      deps: {
        claudeCliModels: async () => null,
        readClaudeOAuth: async () => ({
          accessToken: "oauth-token",
          refreshable: true,
          subscriptionType: "max",
          rateLimitTier: null,
          expiresAt: Date.now() + 60_000,
        }),
        readJson: async () => null,
        fetchJson: async (url) => {
          calls.push(url);
          return {
            status: 200,
            body: {
              additional_model_options: [
                { model: "claude-sonnet-4-6", name: "Sonnet 4.6", description: "Fast" },
              ],
            },
            error: null,
          };
        },
      },
    },
  );

  assert.equal(result.status, "ok");
  assert.deepEqual(result.models.map((model) => model.id), ["claude-sonnet-4-6"]);
  assert.equal(calls.length, 1);
  assert.match(calls[0] ?? "", /\/api\/claude_cli\/bootstrap/);
  assert.ok(!calls.some((url) => url.includes("/v1/models")));
});

test("Claude's default config reads its cache beside the directory, not inside it", async () => {
  resetModelCatalogCache();
  const seen: string[] = [];
  const expected = claudeAppStateFile(claudeAmbientConfigDir());
  const result = await discoverModelCatalog(
    harness({ id: "claude", name: "Claude Code", adapter: "claude" }),
    null,
    {
      force: true,
      deps: {
        claudeCliModels: async () => null,
        readClaudeOAuth: async () => null,
        readJson: async (file: string) => {
          seen.push(file);
          return file === expected
            ? { additionalModelOptionsCache: [{ value: "claude-opus-4-6", label: "Opus 4.6" }] }
            : null;
        },
      },
    },
  );

  assert.ok(seen.includes(expected), `expected ${expected} in ${seen.join(", ")}`);
  assert.deepEqual(result.models.map((model) => model.id), ["claude-opus-4-6"]);
});

test("a failed Claude OAuth refresh keeps the account's cached list instead of an empty error", async () => {
  resetModelCatalogCache();
  const result = await discoverModelCatalog(
    harness({ id: "claude", name: "Claude Code", adapter: "claude" }),
    "/Users/me/.claude-work",
    {
      force: true,
      deps: {
        claudeCliModels: async () => null,
        readClaudeOAuth: async () => ({
          accessToken: "expired-token",
          refreshable: false,
          subscriptionType: "max",
          rateLimitTier: null,
          expiresAt: Date.now() - 60_000,
        }),
        readJson: async () => ({
          additionalModelOptionsCache: [{ value: "claude-opus-4-6", label: "Opus 4.6" }],
        }),
        fetchJson: async () => ({ status: 401, body: null, error: "HTTP 401" }),
      },
    },
  );

  assert.deepEqual(result.models.map((model) => model.id), ["claude-opus-4-6"]);
  assert.equal(result.stale, true);
  assert.match(result.detail ?? "", /last known|may be stale/i);
});

test("Codex's own debug models command supplies its live catalog", async () => {
  resetModelCatalogCache();
  const calls: string[][] = [];
  const result = await discoverModelCatalog(
    harness({ id: "codex", name: "Codex CLI", adapter: "codex", version: "0.167.0" }),
    "/Users/me/.codex",
    {
      force: true,
      deps: {
        run: async (_binary, args, env) => {
          calls.push(args);
          assert.equal(env.CODEX_HOME, "/Users/me/.codex");
          return {
            code: 0,
            stdout: JSON.stringify({
              models: [{ slug: "gpt-5.4", display_name: "GPT-5.4", description: "Frontier" }],
            }),
            stderr: "",
          };
        },
        readJson: async () => null,
        readCodexAuth: async () => ({
          accessToken: null,
          accountId: null,
          apiKey: null,
          account: null,
        }),
      },
    },
  );

  assert.equal(result.status, "ok");
  assert.deepEqual(result.models.map((model) => model.id), ["gpt-5.4"]);
  assert.deepEqual(calls[0], ["debug", "models"]);
});

test("a working variant account answers model discovery when the ambient login does not", async () => {
  resetModelCatalogCache();
  const tried: string[] = [];
  const scan = await attachModelCatalogs(
    [harness({ id: "claude", name: "Claude Code", adapter: "claude" })],
    [
      instance({ harnessId: "claude", configPath: "/Users/me/.claude", id: "rt:claude:default" }),
      instance({ harnessId: "claude", configPath: "/Users/me/.claude-work", id: "rt:claude:work" }),
    ],
    {
      force: true,
      deps: {
        claudeCliModels: async () => null,
        readClaudeOAuth: async (dir: string) => {
          tried.push(dir);
          return dir.includes("work")
            ? {
                accessToken: "work-token",
                refreshable: true,
                subscriptionType: "max",
                rateLimitTier: null,
                expiresAt: Date.now() + 60_000,
              }
            : null;
        },
        readJson: async () => null,
        fetchJson: async () => ({
          status: 200,
          body: {
            additional_model_options: [{ model: "claude-sonnet-4-6", name: "Sonnet 4.6" }],
          },
          error: null,
        }),
      },
    },
  );

  assert.equal(scan.catalogs.claude.status, "ok");
  assert.deepEqual(tried, ["/Users/me/.claude", "/Users/me/.claude-work"]);
});

test("a signed-out account's cached list does not hide a signed-in account's live list", async () => {
  resetModelCatalogCache();
  const scan = await attachModelCatalogs(
    [harness({ id: "claude", name: "Claude Code", adapter: "claude" })],
    [
      instance({ harnessId: "claude", configPath: "/Users/me/.claude", id: "rt:claude:default" }),
      instance({ harnessId: "claude", configPath: "/Users/me/.claude-work", id: "rt:claude:work" }),
    ],
    {
      force: true,
      deps: {
        claudeCliModels: async () => null,
        readClaudeOAuth: async (dir: string) =>
          dir.includes("work")
            ? { accessToken: "work-token", refreshable: true, subscriptionType: "max", rateLimitTier: null, expiresAt: Date.now() + 60_000 }
            : null,
        // Only the signed-out default account has a cached list.
        readJson: async (file: string) =>
          file.includes("claude-work") ? null : { additionalModelOptionsCache: [{ value: "claude-fable-5-1", label: "Fable 5.1" }] },
        fetchJson: async () => ({
          status: 200,
          body: {
            additional_model_options: [
              { model: "claude-opus-5-5", name: "Opus 5.5" },
              { model: "claude-sonnet-5-5", name: "Sonnet 5.5" },
            ],
          },
          error: null,
        }),
      },
    },
  );

  assert.equal(scan.catalogs.claude.status, "ok");
  assert.equal(scan.catalogs.claude.stale, false);
  assert.deepEqual(
    scan.catalogs.claude.models.map((model) => model.id),
    ["claude-opus-5-5", "claude-sonnet-5-5"],
  );
});

test("Claude's models are the ones its CLI reports for the account, not the additional-options endpoint", async () => {
  resetModelCatalogCache();
  const asked: Array<string | undefined> = [];
  const result = await discoverModelCatalog(
    harness({ id: "claude", name: "Claude Code", adapter: "claude" }),
    "/Users/me/.claude-work",
    {
      force: true,
      deps: {
        claudeCliModels: async (binary: string, env: NodeJS.ProcessEnv) => {
          assert.ok(binary);
          asked.push(env.CLAUDE_CONFIG_DIR);
          return {
            models: [
              { value: "default", resolvedModel: "claude-opus-5-5", displayName: "Default (recommended)", description: "Opus 5.5" },
              { value: "opus", resolvedModel: "claude-opus-5-5", displayName: "Opus 5.5", description: "For complex work and everyday tasks" },
              { value: "fable", resolvedModel: "claude-fable-5-2", displayName: "Fable 5.2", description: "For your toughest challenges" },
              { value: "claude-haiku-4-5-20251001", displayName: "Haiku 4.5" },
              { displayName: "No value" },
            ],
          };
        },
        fetchJson: async () => {
          throw new Error("the endpoint is not asked when the CLI answers");
        },
      },
    },
  );
  assert.equal(result.status, "ok");
  assert.equal(result.stale, false);
  assert.deepEqual(
    result.models.map((model) => [model.id, model.label]),
    [["opus", "Opus 5.5"], ["fable", "Fable 5.2"], ["claude-haiku-4-5-20251001", "Haiku 4.5"]],
  );
  assert.equal(result.models[0]?.description, "For complex work and everyday tasks");
  // It is asked as the account in question, by pointing it at that account's config folder.
  assert.deepEqual(asked, ["/Users/me/.claude-work"]);
  assert.deepEqual(parseClaudeCliModels({ models: "nope" }), []);
  assert.deepEqual(parseClaudeCliModels(null), []);
});
