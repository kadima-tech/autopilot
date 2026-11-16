import assert from "node:assert/strict";
import test from "node:test";
import { BUILTIN_PLUGINS, DEFAULT_LAYOUT, Layout, PluginManifest } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { builtinServerPlugins } from "../plugins/builtins";
import {
  installPlugin,
  loadWorkspace,
  resetLayout,
  saveLayout,
  setPluginEnabled,
  uninstallPlugin,
} from "./workspace";

const kanban = PluginManifest.parse({
  id: "acme.kanban",
  name: "Kanban",
  version: "0.1.0",
  source: { kind: "git", url: "https://example.test/kanban.git", rev: "main" },
  contributes: [{ id: "view", kind: "view", title: "Kanban", handles: ["board.open"] }],
});

const withKanban = Layout.parse({
  ...DEFAULT_LAYOUT,
  views: [...DEFAULT_LAYOUT.views, { id: "kanban", contribution: "acme.kanban/view" }],
});

test("a fresh install opens with the built-in plugins and the default layout", async () => {
  const db = await openMemoryDb();
  const workspace = await loadWorkspace(db);
  assert.deepEqual(
    workspace.plugins.map((plugin) => [plugin.manifest.id, plugin.enabled, plugin.builtin]),
    [...BUILTIN_PLUGINS, ...builtinServerPlugins().map((plugin) => plugin.manifest)].map((manifest) => [
      manifest.id,
      true,
      true,
    ]),
  );
  assert.deepEqual(workspace.layout, DEFAULT_LAYOUT);
  assert.deepEqual(workspace.resolved, DEFAULT_LAYOUT);
  assert.equal(workspace.revision, 0);
  await db.close();
});

test("an installed plugin's view can be laid out, and leaves the resolved layout when uninstalled", async () => {
  const db = await openMemoryDb();
  const installed = await installPlugin(db, kanban);
  assert.ok(installed.ok);
  assert.equal(installed.workspace.revision, 1);
  assert.deepEqual(installed.workspace.layout, DEFAULT_LAYOUT, "installing does not change the layout");

  const saved = await saveLayout(db, withKanban, 1);
  assert.ok(saved.ok);
  assert.ok(saved.workspace.resolved.views.some((view) => view.id === "kanban"));

  const removed = await uninstallPlugin(db, "acme.kanban");
  assert.ok(removed.ok);
  assert.ok(removed.workspace.layout.views.some((view) => view.id === "kanban"), "the saved layout is kept");
  assert.ok(!removed.workspace.resolved.views.some((view) => view.id === "kanban"));
  assert.equal(removed.workspace.revision, 3);
  await db.close();
});

test("a layout saved against a stale revision is refused", async () => {
  const db = await openMemoryDb();
  assert.ok((await saveLayout(db, DEFAULT_LAYOUT, 0)).ok);
  const stale = await saveLayout(db, DEFAULT_LAYOUT, 0);
  assert.equal(stale.ok, false);
  await db.close();
});

test("a built-in plugin can be disabled and enabled, but not uninstalled or replaced", async () => {
  const db = await openMemoryDb();
  const disabled = await setPluginEnabled(db, "autopilot.design", false);
  assert.ok(disabled.ok);
  assert.equal(disabled.workspace.plugins.find((p) => p.manifest.id === "autopilot.design")?.enabled, false);
  assert.ok(!disabled.workspace.resolved.views.some((view) => view.id === "design"));

  const enabled = await setPluginEnabled(db, "autopilot.design", true);
  assert.ok(enabled.ok);
  assert.deepEqual(enabled.workspace.resolved, DEFAULT_LAYOUT);

  assert.equal((await uninstallPlugin(db, "autopilot.design")).ok, false);
  assert.equal((await installPlugin(db, { ...kanban, id: "autopilot.design" })).ok, false);
  assert.equal((await setPluginEnabled(db, "acme.missing", false)).ok, false);
  await db.close();
});

test("resetting follows the default layout again", async () => {
  const db = await openMemoryDb();
  await installPlugin(db, kanban);
  await saveLayout(db, withKanban);
  const reset = await resetLayout(db);
  assert.ok(reset.ok);
  assert.deepEqual(reset.workspace.layout, DEFAULT_LAYOUT);
  await db.close();
});
