import assert from "node:assert/strict";
import test from "node:test";
import type { DetectedHarness, HarnessInstance } from "@autopilot/contracts";
import {
  attachModelCatalogs,
  discoverModelCatalog,
  parseAntigravityModels,
  parseClaudeCachedModels,
  parseGrokModels,
  parseOpencodeModels,
  parseProviderModels,
  resetModelCatalogCache,
} from "./model-catalog";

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
      { id: "claude-fable-5-1[1m]", label: "Fable", description: "Fable 5.1" },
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
