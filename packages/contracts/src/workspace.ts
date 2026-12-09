/*
 * The workspace configuration: which plugins are installed and how their
 * contributions are laid out. The control plane owns both, so every client on
 * it opens with the same setup; a client only decides whether it has the code
 * for a contribution the layout names.
 *
 * `workspace.defaults.json` is the default setup. The native client reads the
 * same file, so the built-in plugins and layout are declared once.
 */

import { z } from "zod";
import { ContributionRef, LocalId, PluginId } from "./plugin-ids";
import defaults from "../../../crates/contracts/data/workspace.defaults.json";

/**
 * The manifest format this build writes and fully understands. A manifest
 * declaring a later version is refused at install, with a message saying so,
 * rather than half-understood.
 */
export const MANIFEST_VERSION = 1;

/**
 * The contribution kinds this build knows what to do with. A manifest may
 * name others: they are stored and served untouched, and ignored by a host
 * that does not know them, so a plugin written for a later Autopilot still
 * installs here with the parts this build supports.
 */
export const CONTRIBUTION_KINDS = ["view", "node", "tab", "panel", "widgets", "command", "status", "settings"] as const;
export type KnownContributionKind = (typeof CONTRIBUTION_KINDS)[number];

const Kind = z
  .string()
  .trim()
  .regex(/^[a-z0-9]+(?:[.-][a-z0-9]+)*$/, "A kind is lowercase words joined by dots or dashes")
  .max(40);

/*
 * Every object in a manifest is loose: fields this build does not know are
 * kept as written. That is what lets a later version add a field (or a whole
 * section) without a migration, and without an older control plane stripping
 * it from a plugin installed through it.
 */

export const PluginContribution = z.looseObject({
  /** Unique within the plugin; the contribution is referred to as `<plugin id>/<id>`. */
  id: LocalId,
  /** What it is: one of the kinds below, or a later one this build keeps and ignores. */
  kind: Kind,
  /** Its name in navigation, tabs and the palette. */
  title: z.string().trim().min(1).max(80),
  /** The slot a tab, panel or widget set fills, as `<plugin>/<slot>`. */
  slot: ContributionRef.optional(),
  /** The intents a view or node can receive, such as `workstream.open`. */
  handles: z.array(LocalId).max(64).default([]),
  /** The view a node container opens, as `<plugin>/<contribution>`. */
  view: ContributionRef.optional(),
  /** A command's type column in the palette, such as "View". */
  group: z.string().trim().min(1).max(40).optional(),
});
export type PluginContribution = z.infer<typeof PluginContribution>;

/**
 * Where a plugin's code comes from. `builtin` ships with the app; `git` is a
 * repository at a revision. Other kinds are kept as written for a later build.
 */
export const PluginSource = z.union([
  z.looseObject({ kind: z.literal("builtin") }),
  z.looseObject({
    kind: z.literal("git"),
    url: z.string().trim().min(1).max(2000),
    rev: z.string().trim().min(1).max(200),
  }),
  // A folder on the control plane's own disk, for developing a plugin.
  z.looseObject({ kind: z.literal("path"), path: z.string().trim().min(1).max(2000) }),
  z.looseObject({ kind: Kind }),
]);
export type PluginSource = z.infer<typeof PluginSource>;

/** The native client's half of a plugin: a Rust crate built into the app. */
export const PluginClient = z.looseObject({
  /** The crate inside the source that implements `autopilot_plugin::Plugin`. */
  crate: z.string().trim().min(1).max(120),
  /** Path of that crate within the source; the root when omitted. */
  path: z.string().trim().max(400).optional(),
  /** The plugin SDK version it was written against. */
  sdk: z.number().int().min(1),
});
export type PluginClient = z.infer<typeof PluginClient>;

/** Where a plugin's server half runs. Absent means `node`; only a built-in plugin can be `native`; `wasm` is a WebAssembly component the plugin runner runs. */
export const PluginServerRuntime = z.enum(["node", "native", "wasm"]);
export type PluginServerRuntime = z.infer<typeof PluginServerRuntime>;

/** The control plane's half of a plugin: code run in its own environment. */
export const PluginServer = z
  .looseObject({
    /** The module inside the source the plugin host loads; none for a native one, whose code is compiled into the server. */
    entry: z.string().trim().min(1).max(400).optional(),
    /** Where it runs: `native`, code compiled into the server, for a built-in plugin only; `wasm`, a WebAssembly component in a runner process; `node` (the default), a JavaScript module, which no longer runs. */
    runtime: PluginServerRuntime.optional(),
    /** The server plugin API version it was written against. */
    api: z.number().int().min(1),
    /** The hosts a WebAssembly server half may send HTTP requests to; it reaches no other. Needs the `network:fetch` permission. */
    network: z
      .array(
        z
          .string()
          .trim()
          .regex(/^[A-Za-z0-9.:-]+$/, "A host is a name or an address, without a scheme or a path")
          .min(1)
          .max(253),
      )
      .max(32)
      .default([]),
  })
  .superRefine((server, ctx) => {
    const native = server.runtime === "native";
    if (native && server.entry !== undefined) {
      ctx.addIssue({ code: "custom", path: ["entry"], message: "A native server half has no entry: its code is compiled into the server" });
    }
    if (!native && server.entry === undefined) ctx.addIssue({ code: "custom", path: ["entry"], message: "Name the module the plugin host loads" });
  });
export type PluginServer = z.infer<typeof PluginServer>;

/** The worker's half of a plugin: code loaded into the worker process, such as a harness's adapter. */
export const PluginWorker = z.looseObject({
  /** The module inside the source the worker loads. */
  entry: z.string().trim().min(1).max(400),
  /** The worker plugin API version it was written against. */
  api: z.number().int().min(1),
});
export type PluginWorker = z.infer<typeof PluginWorker>;

/** What a plugin with a worker half must ask for: it runs programs on worker computers. */
export const PERMISSION_WORKER_EXECUTE = "worker:execute";

/** What an installed plugin must ask for to add to an agent's instructions. */
export const PERMISSION_AGENTS_EXTEND = "agents:extend";

/** What an installed plugin must ask for to register a tracker (its tickets become cards). */
export const PERMISSION_TASKS_WRITE = "tasks:write";

/** What a plugin whose server half sends HTTP requests (`server.network`) must ask for. */
export const PERMISSION_NETWORK_FETCH = "network:fetch";

/** Permissions the person installing a plugin must approve by name; asking for one is not enough. */
export const APPROVED_PERMISSIONS: readonly string[] = [PERMISSION_WORKER_EXECUTE, PERMISSION_NETWORK_FETCH];

/** The worker plugin API this build runs. A manifest written for a later one is refused. */
export const WORKER_PLUGIN_API_VERSION = 1;

/** The permissions a manifest asks for that still need approving. */
export function unapprovedPermissions(manifest: { permissions: string[] }, approved: readonly string[] = []): string[] {
  return manifest.permissions.filter((permission) => APPROVED_PERMISSIONS.includes(permission) && !approved.includes(permission));
}

/** An installed plugin's worker half as the control plane hands it to an approved worker. */
export interface WorkerPluginPackage {
  id: string;
  version: string;
  /** The module to load, relative to the package's root. */
  entry: string;
  /** The plugin's files; `content` is base64. */
  files: Array<{ path: string; content: string }>;
}

export const PluginManifest = z
  .looseObject({
    /** The manifest format; absent means 1. */
    manifestVersion: z.number().int().min(1).default(1),
    /** The plugin's id, such as `acme.kanban`. It namespaces everything the plugin contributes. */
    id: PluginId,
    /** The name people see in Settings → Plugins. */
    name: z.string().trim().min(1).max(80),
    /** The plugin's own version, free-form. */
    version: z.string().trim().min(1).max(40),
    /** One or two sentences on what the plugin does. */
    description: z.string().trim().max(400).default(""),
    /** Where the code comes from: `builtin`, `git` (a url and revision) or `path` (a folder on the control plane). */
    source: PluginSource,
    /** What the plugin asks to be allowed to do, as `<area>:<action>` names. */
    permissions: z.array(z.string().trim().min(1).max(80)).max(64).default([]),
    /** Other plugins this one needs enabled, such as the owner of a slot it fills. */
    requires: z.array(PluginId).max(64).default([]),
    /** The native half: a Rust crate built into the app on each computer that approves it. */
    client: PluginClient.optional(),
    /** The control-plane half: the module whose default export has `setup(host)`. */
    server: PluginServer.optional(),
    /** The worker half: code loaded into the worker process. Needs the `worker:execute` permission. */
    worker: PluginWorker.optional(),
    /** What the plugin provides; each entry is named `<plugin id>/<contribution id>`. */
    contributes: z.array(PluginContribution).max(200).default([]),
  })
  .superRefine((manifest, ctx) => {
    const seen = new Set<string>();
    for (const contribution of manifest.contributes) {
      if (seen.has(contribution.id)) {
        ctx.addIssue({ code: "custom", message: `Contribution "${contribution.id}" is declared twice` });
      }
      seen.add(contribution.id);
    }
  });
export type PluginManifest = z.infer<typeof PluginManifest>;

/** Why a manifest cannot be installed on this build, or null when it can. */
export function manifestProblem(manifest: PluginManifest): string | null {
  if (manifest.manifestVersion > MANIFEST_VERSION) {
    return `"${manifest.name}" uses manifest version ${manifest.manifestVersion}; this Autopilot understands up to ${MANIFEST_VERSION}. Update Autopilot to install it.`;
  }
  if (manifest.server && manifest.server.api > SERVER_PLUGIN_API_VERSION) {
    return `"${manifest.name}" needs server plugin API ${manifest.server.api}; this Autopilot provides ${SERVER_PLUGIN_API_VERSION}. Update Autopilot to install it.`;
  }
  if (manifest.worker && manifest.worker.api > WORKER_PLUGIN_API_VERSION) {
    return `"${manifest.name}" needs worker plugin API ${manifest.worker.api}; this Autopilot provides ${WORKER_PLUGIN_API_VERSION}. Update Autopilot to install it.`;
  }
  if (manifest.server?.runtime === "native" && manifest.source.kind !== "builtin") {
    return `"${manifest.name}" has a native server half, which only a plugin built into Autopilot can have.`;
  }
  if (manifest.server && manifest.server.network.length > 0 && !manifest.permissions.includes(PERMISSION_NETWORK_FETCH)) {
    return `"${manifest.name}" sends HTTP requests (server.network), so its manifest must ask for the "${PERMISSION_NETWORK_FETCH}" permission.`;
  }
  if (manifest.server && manifest.server.network.length > 0 && manifest.server.runtime !== "wasm") {
    return `"${manifest.name}" lists hosts for its server half (server.network), which only a WebAssembly one can be limited to.`;
  }
  if (manifest.worker && !manifest.permissions.includes(PERMISSION_WORKER_EXECUTE)) {
    return `"${manifest.name}" has code that runs on worker computers, so its manifest must ask for the "${PERMISSION_WORKER_EXECUTE}" permission.`;
  }
  return null;
}

export interface InstalledPlugin {
  manifest: PluginManifest;
  enabled: boolean;
  /** Shipped with the app: it can be disabled but not uninstalled. */
  builtin: boolean;
  /** How the plugin's server half is doing, when it has one. */
  server?: PluginServerStatus;
  /** What its server half registered that a client lists by name. Absent when nothing. */
  provides?: PluginProvides;
}

export interface PluginProvides {
  /** The trackers a project can connect: the provider id a connection is saved under, and its name. */
  trackers?: Array<{ id: string; label: string }>;
}

/** The slot a tracker's connection panel fills, in a project's Integrations tab. */
export const INTEGRATIONS_SLOT = "autopilot.projects/integrations";

export interface PluginServerStatus {
  state: "running" | "failed" | "off";
  /** Why it failed, in a sentence. */
  error?: string;
}

/** The file at the root of a plugin's source that holds its manifest. */
export const PLUGIN_MANIFEST_FILE = "autopilot-plugin.json";

/** The server plugin API this build runs: 2 is the WebAssembly interface (`crates/plugin-sdk/wit/plugin.wit`), 1 the Node plugin host's. A manifest written for a later one is refused. */
export const SERVER_PLUGIN_API_VERSION = 2;

export const VIEW_PLACEMENTS = ["main", "preferences"] as const;

export const LayoutView = z.looseObject({
  /** The view's route id (`autopilot://<id>`), stable across contribution swaps. */
  id: LocalId,
  contribution: ContributionRef,
  /** Overrides the contribution's title in navigation. */
  title: z.string().trim().min(1).max(80).optional(),
  placement: z.enum(VIEW_PLACEMENTS).default("main"),
  shortcut: z.string().trim().min(1).max(40).optional(),
});
export type LayoutView = z.infer<typeof LayoutView>;

export const Layout = z
  .looseObject({
    version: z.literal(1),
    views: z.array(LayoutView).min(1).max(64),
    defaultView: LocalId,
    /** The ordered contributions filling each slot. */
    slots: z.record(ContributionRef, z.array(ContributionRef).max(64)).default({}),
    /** The view that receives each intent. */
    intents: z.record(LocalId, LocalId).default({}),
  })
  .superRefine((layout, ctx) => {
    const ids = new Set<string>();
    for (const view of layout.views) {
      if (ids.has(view.id)) ctx.addIssue({ code: "custom", message: `View "${view.id}" is listed twice` });
      ids.add(view.id);
    }
    if (!layout.views.some((view) => view.placement === "main")) {
      ctx.addIssue({ code: "custom", message: "A layout needs at least one view in the main window" });
    }
  });
export type Layout = z.infer<typeof Layout>;

export interface WorkspaceConfig {
  plugins: InstalledPlugin[];
  /** The stored layout, as saved. */
  layout: Layout;
  /** `layout` with everything a disabled or missing plugin provides removed. */
  resolved: Layout;
  /** Bumped by every layout or plugin change. */
  revision: number;
}

export const BUILTIN_PLUGINS: readonly PluginManifest[] = defaults.plugins.map((plugin) =>
  PluginManifest.parse(plugin),
);
export const DEFAULT_LAYOUT: Layout = Layout.parse(defaults.layout);

export function contributionRef(pluginId: string, contributionId: string): string {
  return `${pluginId}/${contributionId}`;
}

/**
 * The plugins in effect: enabled, and with everything they require in effect
 * too. A plugin whose requirement is missing or disabled is left out rather
 * than half-working.
 */
export function activePlugins(plugins: readonly InstalledPlugin[]): InstalledPlugin[] {
  let active = plugins.filter((plugin) => plugin.enabled);
  for (;;) {
    const ids = new Set(active.map((plugin) => plugin.manifest.id));
    const next = active.filter((plugin) => plugin.manifest.requires.every((id) => ids.has(id)));
    if (next.length === active.length) return next;
    active = next;
  }
}

/** Every contribution the plugins in effect provide, by reference. */
export function enabledContributions(plugins: readonly InstalledPlugin[]): Map<string, PluginContribution> {
  const available = new Map<string, PluginContribution>();
  for (const plugin of activePlugins(plugins)) {
    for (const contribution of plugin.manifest.contributes) {
      available.set(contributionRef(plugin.manifest.id, contribution.id), contribution);
    }
  }
  return available;
}

/** Every default slot entry a saved layout has been offered, so one the user removed stays removed. */
export const OFFERED_DEFAULTS_KEY = "offeredDefaults";

/**
 * A saved layout with the default slot entries it has not been offered yet,
 * each placed after its nearest predecessor in the default order (a new tab
 * appears for users whose layout predates it). A slot the saved layout does
 * not list is left alone: it already shows every tab. A layout saved before
 * the record existed is offered every default it lacks, once.
 */
export function withNewDefaults(layout: Layout): Layout {
  const recorded = (layout as Record<string, unknown>)[OFFERED_DEFAULTS_KEY];
  const offered = new Set(Array.isArray(recorded) ? recorded.filter((entry): entry is string => typeof entry === "string") : []);
  const slots: Record<string, string[]> = { ...layout.slots };
  for (const [slot, defaults] of Object.entries(DEFAULT_LAYOUT.slots)) {
    const saved = slots[slot];
    if (!saved) continue;
    const entries = [...saved];
    defaults.forEach((entry, index) => {
      if (entries.includes(entry) || offered.has(entry) || entries.length >= 64) return;
      const before = defaults.slice(0, index).reverse().find((earlier) => entries.includes(earlier));
      entries.splice(before === undefined ? 0 : entries.indexOf(before) + 1, 0, entry);
    });
    slots[slot] = entries;
  }
  const all = Object.values(DEFAULT_LAYOUT.slots).flat();
  return { ...layout, slots, [OFFERED_DEFAULTS_KEY]: [...new Set([...offered, ...all])].sort() };
}

/**
 * The layout a client renders: views, slot entries and intent targets whose
 * plugin is disabled or gone are dropped, so a layout saved before a plugin
 * was removed still opens. A layout left with no main view falls back to the
 * default layout's views that are still available.
 */
export function resolveLayout(layout: Layout, plugins: readonly InstalledPlugin[]): Layout {
  const available = enabledContributions(plugins);
  const provides = (view: LayoutView) => available.get(view.contribution)?.kind === "view";

  let views = layout.views.filter(provides);
  if (!views.some((view) => view.placement === "main")) {
    const kept = new Set(views.map((view) => view.id));
    views = [...views, ...DEFAULT_LAYOUT.views.filter((view) => provides(view) && !kept.has(view.id))];
  }

  const main = views.filter((view) => view.placement === "main");
  const defaultView = main.some((view) => view.id === layout.defaultView)
    ? layout.defaultView
    : (main[0]?.id ?? layout.defaultView);

  const slots: Record<string, string[]> = {};
  for (const [slot, entries] of Object.entries(layout.slots)) {
    slots[slot] = entries.filter((entry) => available.has(entry));
  }

  const byId = new Map(views.map((view) => [view.id, view]));
  const intents: Record<string, string> = {};
  for (const [intent, viewId] of Object.entries(layout.intents)) {
    // A target that no longer declares the intent (a saved layout from
    // before the intent moved to another view) is dropped like a missing one.
    const view = byId.get(viewId);
    if (view && available.get(view.contribution)?.handles.includes(intent)) intents[intent] = viewId;
  }
  // An intent whose view went away moves to the first view that declares it.
  for (const view of views) {
    for (const intent of available.get(view.contribution)?.handles ?? []) {
      if (!(intent in intents)) intents[intent] = view.id;
    }
  }

  return { ...layout, version: 1, views, defaultView, slots, intents };
}
