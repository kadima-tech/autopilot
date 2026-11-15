import assert from "node:assert/strict";
import test from "node:test";
import { effectiveProjectConfiguration, parseHarnessDefaults, pickHarnessSettings, projectHarnessPolicy } from "./index";

const GLOBAL = {
  allowedHarnesses: ["claude", "codex"],
  defaultHarness: "claude",
  harnessAccounts: { claude: "prof_personal", codex: "prof_chatgpt" },
  harnessModels: { claude: "claude/opus" },
  billingMode: "subscription" as const,
  autoApproveTools: true,
};

test("a project that sets nothing runs on the global setup", () => {
  const { configuration, sources } = effectiveProjectConfiguration(GLOBAL, { planning: { autonomy: "delegate" } });
  assert.deepEqual(configuration.allowedHarnesses, ["claude", "codex"]);
  assert.equal(configuration.defaultHarness, "claude");
  assert.equal(configuration.billingMode, "subscription");
  assert.deepEqual(configuration.planning, { autonomy: "delegate" }, "other configuration is kept");
  assert.equal(sources.defaultHarness, "global");
  assert.equal(sources.autoRouteModels, "default", "nothing set anywhere: the reader's built-in default applies");
  assert.equal(projectHarnessPolicy(configuration).defaultHarness, "claude");
});

test("a project override wins; maps merge per harness; resetting restores the global value", () => {
  const project = { defaultHarness: "codex", harnessAccounts: { claude: "prof_work" }, billing: "credits" };
  const { configuration, sources } = effectiveProjectConfiguration(GLOBAL, project);
  assert.equal(configuration.defaultHarness, "codex");
  assert.deepEqual(configuration.harnessAccounts, { claude: "prof_work", codex: "prof_chatgpt" });
  assert.equal(configuration.billingMode, "credits", "an old key name still counts as an override");
  assert.equal(configuration.billing, undefined, "old names are folded into the current one");
  assert.equal(sources.harnessAccounts, "project");
  const reset = effectiveProjectConfiguration(GLOBAL, { harnessAccounts: { claude: "prof_work" } });
  assert.equal(reset.configuration.defaultHarness, "claude");
  assert.equal(reset.sources.defaultHarness, "global");
});

test("a project's harness list replaces the global one, and an empty list disables every harness", () => {
  assert.deepEqual(effectiveProjectConfiguration(GLOBAL, { allowedHarnesses: ["grok"] }).configuration.allowedHarnesses, ["grok"]);
  const none = effectiveProjectConfiguration(GLOBAL, { harnesses: [] });
  assert.deepEqual(none.configuration.allowedHarnesses, []);
  assert.equal(none.sources.allowedHarnesses, "project");
  assert.deepEqual(pickHarnessSettings({ harnessAccounts: {} }), {}, "an empty map sets nothing");
});

test("without global defaults a project behaves exactly as before", () => {
  const project = { allowedHarnesses: "claude, codex", autoRouteModels: false, autoApproveTools: true };
  const { configuration } = effectiveProjectConfiguration(null, project);
  assert.deepEqual(projectHarnessPolicy(configuration), projectHarnessPolicy(project));
  assert.equal(configuration.autoApproveTools, true);
});

test("global defaults are validated", () => {
  assert.equal(parseHarnessDefaults({ billingMode: "subscription", defaultHarness: "codex" }).ok, true);
  assert.equal(parseHarnessDefaults({ billingMode: "free beer" }).ok, false);
  assert.equal(parseHarnessDefaults({ colour: "blue" }).ok, false);
  assert.equal(parseHarnessDefaults([]).ok, false);
});
