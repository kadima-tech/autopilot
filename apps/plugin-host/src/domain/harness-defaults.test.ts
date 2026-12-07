import assert from "node:assert/strict";
import test from "node:test";
import { projectHarnessPolicy } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { effectiveConfiguration, loadAppSettings, saveAppSettings } from "./app-settings";
import { listProjectViews } from "./views";

test("global harness defaults are saved, validated, and inherited by projects that set nothing", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug, configuration) values
      ('p_plain','Plain','plain','{}'),
      ('p_own','Own','own','{"defaultHarness":"codex","billing":"credits"}');
  `);

  const refused = await saveAppSettings(db, { harnessDefaults: { billingMode: "free beer" } } as never);
  assert.equal(refused.ok, false);

  const saved = await saveAppSettings(db, {
    harnessDefaults: { allowedHarnesses: ["claude", "codex"], defaultHarness: "claude", billingMode: "subscription" },
  } as never);
  assert.equal(saved.ok, true, saved.error);
  assert.deepEqual((await loadAppSettings(db)).harnessDefaults?.allowedHarnesses, ["claude", "codex"]);

  const views = await listProjectViews(db);
  const plain = views.find((view) => view.id === "p_plain")!;
  const own = views.find((view) => view.id === "p_own")!;
  assert.equal(plain.effectiveConfiguration?.defaultHarness, "claude");
  assert.equal(plain.configurationSources?.defaultHarness, "global");
  assert.deepEqual(plain.configuration, {}, "the stored overrides stay as they were");
  assert.equal(own.effectiveConfiguration?.defaultHarness, "codex");
  assert.equal(own.effectiveConfiguration?.billingMode, "credits");
  assert.equal(own.configurationSources?.billingMode, "project");
  assert.deepEqual(own.effectiveConfiguration?.allowedHarnesses, ["claude", "codex"], "inherited where not overridden");

  const policy = projectHarnessPolicy(await effectiveConfiguration(db, {}));
  assert.deepEqual(policy.allowedHarnesses, ["claude", "codex"]);
});
