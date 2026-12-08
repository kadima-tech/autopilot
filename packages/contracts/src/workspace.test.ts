import assert from "node:assert/strict";
import test from "node:test";
import {
  BUILTIN_PLUGINS,
  DEFAULT_LAYOUT,
  Layout,
  MANIFEST_VERSION,
  PluginManifest,
  activePlugins,
  enabledContributions,
  manifestProblem,
  resolveLayout,
  withNewDefaults,
  OFFERED_DEFAULTS_KEY,
  unapprovedPermissions,
  type InstalledPlugin,
} from "./workspace";

const builtins = (disabled: string[] = []): InstalledPlugin[] =>
  BUILTIN_PLUGINS.map((manifest) => ({ manifest, enabled: !disabled.includes(manifest.id), builtin: true }));

const kanban: InstalledPlugin = {
  manifest: PluginManifest.parse({
    id: "acme.kanban",
    name: "Kanban",
    version: "0.1.0",
    source: { kind: "git", url: "https://example.test/kanban.git", rev: "main" },
    contributes: [{ id: "view", kind: "view", title: "Kanban", handles: ["task.open", "board.open"] }],
  }),
  enabled: true,
  builtin: false,
};

test("the default layout only names contributions the built-in plugins provide", () => {
  const available = enabledContributions(builtins());
  for (const view of DEFAULT_LAYOUT.views) {
    assert.equal(available.get(view.contribution)?.kind, "view", view.contribution);
  }
  for (const [slot, entries] of Object.entries(DEFAULT_LAYOUT.slots)) {
    for (const entry of entries) assert.equal(available.get(entry)?.slot, slot, entry);
  }
  const views = new Set(DEFAULT_LAYOUT.views.map((view) => view.id));
  for (const [intent, view] of Object.entries(DEFAULT_LAYOUT.intents)) {
    assert.ok(views.has(view), `${intent} targets ${view}`);
  }
});

test("the default layout resolves to itself", () => {
  assert.deepEqual(resolveLayout(DEFAULT_LAYOUT, builtins()), DEFAULT_LAYOUT);
});

test("a disabled plugin's view, tabs and intents leave the layout", () => {
  const resolved = resolveLayout(DEFAULT_LAYOUT, builtins(["autopilot.engineering"]));
  assert.deepEqual(
    resolved.views.map((view) => view.id),
    ["design", "planning", "projects", "settings"],
  );
  assert.equal(resolved.defaultView, "design");
  assert.deepEqual(resolved.slots["autopilot.engineering/detail"], []);
  assert.equal(resolved.intents["workstream.open"], undefined);
});

test("swapping a view's contribution keeps its route and moves nothing else", () => {
  const layout = Layout.parse({
    ...DEFAULT_LAYOUT,
    views: DEFAULT_LAYOUT.views.map((view) =>
      view.id === "planning" ? { ...view, contribution: "acme.kanban/view" } : view,
    ),
  });
  const resolved = resolveLayout(layout, [...builtins(), kanban]);
  assert.equal(resolved.views.find((view) => view.id === "planning")?.contribution, "acme.kanban/view");
  assert.equal(resolved.intents["task.open"], "planning");
});

test("an intent whose view was removed moves to another view that handles it", () => {
  const layout = Layout.parse({
    ...DEFAULT_LAYOUT,
    views: [...DEFAULT_LAYOUT.views, { id: "kanban", contribution: "acme.kanban/view" }],
  });
  const resolved = resolveLayout(layout, [...builtins(["autopilot.planning"]), kanban]);
  assert.equal(resolved.intents["task.open"], "kanban");
  assert.equal(resolved.intents["notes.open"], undefined);
});

test("a saved intent target that no longer declares the intent follows the view that does", () => {
  // A layout saved when the Head of Product lived in Planning.
  const layout = Layout.parse({
    ...DEFAULT_LAYOUT,
    intents: { ...DEFAULT_LAYOUT.intents, "supervisor.open": "planning" },
  });
  const resolved = resolveLayout(layout, builtins());
  assert.equal(resolved.intents["supervisor.open"], "projects");
  assert.equal(resolved.intents["pm.open"], "planning");
});

test("a layout left without a main view falls back to the default views", () => {
  const layout = Layout.parse({
    version: 1,
    views: [{ id: "kanban", contribution: "acme.kanban/view" }],
    defaultView: "kanban",
  });
  const resolved = resolveLayout(layout, builtins());
  assert.deepEqual(
    resolved.views.map((view) => view.id),
    DEFAULT_LAYOUT.views.map((view) => view.id),
  );
  assert.equal(resolved.defaultView, "engineering");
});

test("a layout must keep a main view and unique view ids", () => {
  assert.equal(
    Layout.safeParse({
      version: 1,
      views: [{ id: "settings", contribution: "autopilot.settings/view", placement: "preferences" }],
      defaultView: "settings",
    }).success,
    false,
  );
  assert.equal(
    Layout.safeParse({
      version: 1,
      views: [
        { id: "a", contribution: "autopilot.design/view" },
        { id: "a", contribution: "autopilot.planning/view" },
      ],
      defaultView: "a",
    }).success,
    false,
  );
});

test("a manifest cannot declare a contribution twice", () => {
  assert.equal(
    PluginManifest.safeParse({
      id: "acme.dup",
      name: "Dup",
      version: "1",
      source: { kind: "builtin" },
      contributes: [
        { id: "view", kind: "view", title: "A" },
        { id: "view", kind: "view", title: "B" },
      ],
    }).success,
    false,
  );
});

/* A plugin written for a later Autopilot must still install on this one. */

const future = {
  id: "acme.future",
  name: "Future",
  version: "2.0.0",
  source: { kind: "registry", name: "acme/future", channel: "stable" },
  client: { crate: "acme-future", sdk: 3, features: ["gpu"] },
  server: { entry: "server/index.mjs", api: 1, sandbox: "strict" },
  marketplace: { category: "boards" },
  contributes: [
    { id: "view", kind: "view", title: "Future", icon: "spark" },
    { id: "dock", kind: "dock.item", title: "Dock", position: "left" },
  ],
};

test("fields and kinds this build does not know are kept, not rejected or stripped", () => {
  const manifest = PluginManifest.parse(future);
  assert.equal(manifest.manifestVersion, 1, "absent means 1");
  assert.deepEqual(manifest.source, future.source);
  assert.deepEqual(manifest.client, future.client);
  assert.deepEqual(manifest.server, { ...future.server, network: [] }, "a field this build adds gets its default");
  assert.deepEqual((manifest as Record<string, unknown>).marketplace, future.marketplace);
  assert.equal(manifest.contributes[1]!.kind, "dock.item");
  assert.equal((manifest.contributes[1] as Record<string, unknown>).position, "left");
  assert.equal((manifest.contributes[0] as Record<string, unknown>).icon, "spark");
  assert.deepEqual(JSON.parse(JSON.stringify(manifest)).marketplace, future.marketplace, "survives storage");
});

test("a contribution of an unknown kind never fills a view", () => {
  const plugin: InstalledPlugin = { manifest: PluginManifest.parse(future), enabled: true, builtin: false };
  const layout = Layout.parse({
    ...DEFAULT_LAYOUT,
    views: [...DEFAULT_LAYOUT.views, { id: "dock", contribution: "acme.future/dock" }],
  });
  const resolved = resolveLayout(layout, [...builtins(), plugin]);
  assert.ok(!resolved.views.some((view) => view.id === "dock"));
});

test("only a manifest format newer than this build's is refused, and says why", () => {
  assert.equal(manifestProblem(PluginManifest.parse(future)), null);
  const newer = PluginManifest.parse({ ...future, manifestVersion: MANIFEST_VERSION + 1 });
  assert.match(manifestProblem(newer) ?? "", /Update Autopilot/);
});

test("a plugin whose requirement is off is out of effect, and so is what needs it", () => {
  const needs = (id: string, requires: string[]): InstalledPlugin => ({
    manifest: PluginManifest.parse({ id, name: id, version: "1", source: { kind: "builtin" }, requires }),
    enabled: true,
    builtin: false,
  });
  const plugins = [
    ...builtins(["autopilot.planning"]),
    needs("acme.cards", ["autopilot.planning"]),
    needs("acme.stats", ["acme.cards"]),
    needs("acme.notes", ["autopilot.design"]),
  ];
  const active = activePlugins(plugins).map((plugin) => plugin.manifest.id);
  assert.ok(!active.includes("acme.cards"));
  assert.ok(!active.includes("acme.stats"));
  assert.ok(active.includes("acme.notes"));
});

test("a manifest written for a later server plugin API is refused, and says why", () => {
  const manifest = PluginManifest.parse({ ...future, server: { entry: "server.mjs", api: 99 } });
  assert.match(manifestProblem(manifest) ?? "", /server plugin API 99/);
});

test("worker code must ask to run on workers, and asking is not approval", () => {
  const worker = { entry: "worker.mjs", api: 1 };
  const silent = PluginManifest.parse({ ...future, worker });
  assert.match(manifestProblem(silent) ?? "", /worker:execute/);
  const asks = PluginManifest.parse({ ...future, worker, permissions: ["worker:execute", "tasks:write"] });
  assert.equal(manifestProblem(asks), null);
  assert.deepEqual(unapprovedPermissions(asks), ["worker:execute"]);
  assert.deepEqual(unapprovedPermissions(asks, ["worker:execute"]), []);
  const later = PluginManifest.parse({ ...future, worker: { entry: "worker.mjs", api: 99 }, permissions: ["worker:execute"] });
  assert.match(manifestProblem(later) ?? "", /worker plugin API 99/);
});

const DETAIL = "autopilot.engineering/detail";
const tab = (id: string) => `autopilot.engineering/${id}`;

test("a layout saved before a tab existed gains it after its predecessor, once", () => {
  const saved = Layout.parse({ ...DEFAULT_LAYOUT, slots: { ...DEFAULT_LAYOUT.slots, [DETAIL]: ["activity", "task", "changes", "memory", "ci"].map(tab) } });
  const upgraded = withNewDefaults(saved);
  assert.deepEqual(upgraded.slots[DETAIL], ["activity", "task", "stages", "changes", "memory", "ci", "terminal", "desktop"].map(tab));
  assert.ok(((upgraded as Record<string, unknown>)[OFFERED_DEFAULTS_KEY] as string[]).includes(tab("stages")));

  // The user then removes it and saves: it stays removed.
  const removed = Layout.parse({ ...upgraded, slots: { ...upgraded.slots, [DETAIL]: ["activity", "task", "changes", "memory", "ci"].map(tab) } });
  assert.deepEqual(withNewDefaults(removed).slots[DETAIL], ["activity", "task", "changes", "memory", "ci"].map(tab));
});

test("new defaults leave the default layout and unlisted slots as they are", () => {
  assert.deepEqual(withNewDefaults(DEFAULT_LAYOUT).slots, DEFAULT_LAYOUT.slots);
  const { [DETAIL]: _dropped, ...rest } = DEFAULT_LAYOUT.slots;
  const unlisted = Layout.parse({ ...DEFAULT_LAYOUT, slots: rest });
  assert.equal(withNewDefaults(unlisted).slots[DETAIL], undefined);
  const roundTrip = Layout.parse(withNewDefaults(DEFAULT_LAYOUT));
  assert.ok(Array.isArray((roundTrip as Record<string, unknown>)[OFFERED_DEFAULTS_KEY]), "the record survives the schema");
});
