import assert from "node:assert/strict";
import test from "node:test";
import type { HarnessModelCatalog } from "@autopilot/contracts";
import {
  catalogForAdapter,
  catalogsFromRuntimes,
  defaultModelFor,
  mergeModelCatalogWithLastKnown,
  modelAlternativesText,
  safeModelCatalog,
  validateModelChoice,
} from "./model-selection";

function catalog(overrides: Partial<HarnessModelCatalog> = {}): HarnessModelCatalog {
  return {
    status: "ok",
    models: [
      { id: "sonnet", label: "Sonnet" },
      { id: "opus", label: "Opus" },
    ],
    stale: false,
    checkedAt: "2026-11-11T10:00:00.000Z",
    detail: null,
    ...overrides,
  };
}

test("a failed refresh keeps the last known models and labels the list stale", () => {
  const merged = mergeModelCatalogWithLastKnown(
    catalog(),
    catalog({ status: "error", models: [], checkedAt: null, detail: "provider down" }),
  );
  assert.equal(merged.status, "error");
  assert.equal(merged.stale, true);
  assert.deepEqual(merged.models.map((model) => model.id), ["sonnet", "opus"]);
  assert.match(merged.detail ?? "", /provider down/);
  assert.match(merged.detail ?? "", /may be stale/i);
});

test("a successful refresh replaces the last known list", () => {
  const merged = mergeModelCatalogWithLastKnown(
    catalog(),
    catalog({ models: [{ id: "new", label: "New" }] }),
  );
  assert.equal(merged.stale, false);
  assert.deepEqual(merged.models.map((model) => model.id), ["new"]);
});

test("an explicit default is a real choice, distinct from an unset model", () => {
  assert.equal(validateModelChoice("claude", "", catalog()).ok, true);
  const unset = validateModelChoice("claude", "", catalog());
  assert.equal(unset.ok && unset.choice, null);

  const explicit = validateModelChoice("claude", "default", catalog());
  assert.equal(explicit.ok, true);
  assert.equal(explicit.ok && explicit.choice?.model, "claude/default");
  assert.equal(explicit.ok && explicit.choice?.harnessDefault, true);
});

test("a removed model is rejected with the live alternatives", () => {
  const result = validateModelChoice("claude", "retired", catalog());
  assert.equal(result.ok, false);
  assert.match(result.ok ? "" : result.error, /currently reports/);
  assert.match(result.ok ? "" : result.error, /sonnet, opus/);
  assert.equal(modelAlternativesText(catalog()), "sonnet, opus");
});

test("an unavailable catalog leaves a saved choice unverified instead of rejecting it", () => {
  const unavailable = safeModelCatalog(null, "Claude is not signed in.");
  const result = validateModelChoice("claude", "private-preview", unavailable);
  assert.equal(result.ok, true);
  assert.equal(result.ok && result.choice?.model, "claude/private-preview");
  assert.equal(result.ok && result.choice?.unverified, true);
});

test("legacy runtime models are catalogued without the adapter prefix", () => {
  const catalogs = catalogsFromRuntimes([
    { capabilities: { adapters: ["claude"], models: ["claude/opus-4", "claude/default", "codex/o3"] } },
  ]);
  const claude = catalogForAdapter(catalogs, "claude");
  assert.equal(claude.status, "ok");
  assert.deepEqual(claude.models.map((model) => model.id), ["opus-4"]);
});

test("the resolved default prefers the harness's reported default", () => {
  const reported = catalog({ models: [{ id: "sonnet", label: "Sonnet" }, { id: "opus", label: "Opus", default: true }] });
  assert.equal(defaultModelFor("claude", reported), "claude/opus");
  assert.equal(defaultModelFor("claude", catalog({ models: [] })), "claude/default");
  assert.equal(defaultModelFor("scripted", catalog()), "scripted/deterministic");
});
