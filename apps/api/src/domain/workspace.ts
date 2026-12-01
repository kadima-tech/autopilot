import {
  BUILTIN_PLUGINS,
  DEFAULT_LAYOUT,
  Layout,
  PluginManifest,
  manifestProblem,
  resolveLayout,
  withNewDefaults,
  type InstalledPlugin,
  type WorkspaceConfig,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { builtinServerPlugins } from "../plugins/builtins";

type Row = Record<string, unknown>;

const LAYOUT_ID = "default";

export type WorkspaceResult = { ok: true; workspace: WorkspaceConfig } | { ok: false; error: string };

function parseJson(value: unknown): unknown {
  if (typeof value !== "string") return value;
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

/**
 * Every plugin that ships with this build: the client plugins the contracts
 * package declares and the server plugins in the repository's `plugins/`.
 */
function builtinManifests(): PluginManifest[] {
  return [...BUILTIN_PLUGINS, ...builtinServerPlugins().map((plugin) => plugin.manifest)];
}

const builtin = (id: string) => builtinManifests().find((manifest) => manifest.id === id);

/**
 * Built-in plugins come from the build itself, so an upgrade changes them
 * without touching the database; their row holds only whether they are on.
 */
export async function listPlugins(db: Db): Promise<InstalledPlugin[]> {
  const rows = await db.rows<Row>(`select id, manifest, enabled from plugins order by installed_at, id`);
  const stored = new Map(rows.map((row) => [String(row.id), row]));

  const plugins: InstalledPlugin[] = builtinManifests().map((manifest) => ({
    manifest,
    enabled: stored.get(manifest.id)?.enabled !== false,
    builtin: true,
  }));
  for (const row of rows) {
    if (builtin(String(row.id))) continue;
    const manifest = PluginManifest.safeParse(parseJson(row.manifest));
    if (manifest.success) plugins.push({ manifest: manifest.data, enabled: row.enabled !== false, builtin: false });
  }
  return plugins;
}

export async function loadWorkspace(db: Db): Promise<WorkspaceConfig> {
  const plugins = await listPlugins(db);
  const row = await db.one<Row>(`select layout, revision from workspace_layouts where id = $1`, [LAYOUT_ID]);
  const saved = Layout.safeParse(parseJson(row?.layout));
  const layout = saved.success ? withNewDefaults(saved.data) : DEFAULT_LAYOUT;
  return { plugins, layout, resolved: resolveLayout(layout, plugins), revision: Number(row?.revision ?? 0) };
}

/**
 * Every workspace write bumps the one revision clients compare against.
 * `layout` is left alone when omitted; null stores "follow the default", so an
 * install that never customised its layout picks up a new default on upgrade.
 */
async function bump(db: Db, layout?: Layout | null): Promise<void> {
  await db.rows(
    `insert into workspace_layouts (id, layout, revision, updated_at)
     values ($1, $2::jsonb, 1, now())
     on conflict (id) do update
       set layout = case when $3 then $2::jsonb else workspace_layouts.layout end,
           revision = workspace_layouts.revision + 1,
           updated_at = now()`,
    [LAYOUT_ID, layout ? JSON.stringify(layout) : null, layout !== undefined],
  );
}

async function done(db: Db): Promise<WorkspaceResult> {
  return { ok: true, workspace: await loadWorkspace(db) };
}

export async function saveLayout(db: Db, layout: Layout, revision?: number): Promise<WorkspaceResult> {
  const current = await loadWorkspace(db);
  if (revision !== undefined && revision !== current.revision) {
    return { ok: false, error: "The layout changed elsewhere. Reload it and try again." };
  }
  await bump(db, layout);
  return done(db);
}

export async function resetLayout(db: Db): Promise<WorkspaceResult> {
  await bump(db, null);
  return done(db);
}

export async function installPlugin(db: Db, manifest: PluginManifest): Promise<WorkspaceResult> {
  if (builtin(manifest.id)) return { ok: false, error: `"${manifest.id}" is a built-in plugin` };
  const problem = manifestProblem(manifest);
  if (problem) return { ok: false, error: problem };
  if (manifest.source.kind === "builtin") {
    return { ok: false, error: "An installed plugin needs a source to fetch it from" };
  }
  await db.tx(async (tx) => {
    await tx.rows(
      `insert into plugins (id, manifest, enabled, builtin)
       values ($1, $2::jsonb, true, false)
       on conflict (id) do update set manifest = excluded.manifest, updated_at = now()`,
      [manifest.id, JSON.stringify(manifest)],
    );
    await bump(tx);
  });
  return done(db);
}

export async function setPluginEnabled(db: Db, pluginId: string, enabled: boolean): Promise<WorkspaceResult> {
  const manifest = builtin(pluginId);
  if (!manifest) {
    const row = await db.one<Row>(`select id from plugins where id = $1`, [pluginId]);
    if (!row) return { ok: false, error: `No plugin "${pluginId}" is installed` };
  }
  await db.tx(async (tx) => {
    await tx.rows(
      `insert into plugins (id, manifest, enabled, builtin)
       values ($1, $2::jsonb, $3, true)
       on conflict (id) do update set enabled = excluded.enabled, updated_at = now()`,
      [pluginId, JSON.stringify(manifest ?? {}), enabled],
    );
    await bump(tx);
  });
  return done(db);
}

export async function uninstallPlugin(db: Db, pluginId: string): Promise<WorkspaceResult> {
  if (builtin(pluginId)) {
    return { ok: false, error: `"${pluginId}" is built in. It can be disabled, not uninstalled.` };
  }
  const removed = await db.tx(async (tx) => {
    const rows = await tx.rows<Row>(`delete from plugins where id = $1 returning id`, [pluginId]);
    if (rows.length) await bump(tx);
    return rows.length > 0;
  });
  if (!removed) return { ok: false, error: `No plugin "${pluginId}" is installed` };
  return done(db);
}
