import type { PluginStorage } from "@autopilot/plugin-api";
import type { Db } from "../db";

type Row = Record<string, unknown>;

/** What a collection or key may be named. */
export const STORAGE_NAME = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,119}$/;
const NAME = STORAGE_NAME;
const MAX_VALUE_BYTES = 256 * 1024;
const MAX_LIST = 1000;

function named(what: string, value: string): string {
  if (!NAME.test(value)) throw new Error(`A ${what} name is 1-120 letters, digits, dots, colons, _ or -`);
  return value;
}

/**
 * One plugin's data. Every statement is bound to `pluginId`, which the host
 * supplies, never the plugin: a plugin cannot name another plugin's rows, and
 * nothing here reaches a core table.
 */
export function pluginStorage(db: Db, pluginId: string): PluginStorage {
  return {
    async get(collection, key) {
      const row = await db.one<Row>(
        `select value from plugin_storage where plugin_id = $1 and collection = $2 and key = $3`,
        [pluginId, named("collection", collection), named("key", key)],
      );
      return row ? parse(row.value) : null;
    },
    async put(collection, key, value) {
      const json = JSON.stringify(value ?? null);
      if (Buffer.byteLength(json) > MAX_VALUE_BYTES) throw new Error("A stored value can be at most 256 KB");
      await db.rows(
        `insert into plugin_storage (plugin_id, collection, key, value, updated_at)
         values ($1, $2, $3, $4::jsonb, now())
         on conflict (plugin_id, collection, key) do update set value = excluded.value, updated_at = now()`,
        [pluginId, named("collection", collection), named("key", key), json],
      );
    },
    async delete(collection, key) {
      await db.rows(`delete from plugin_storage where plugin_id = $1 and collection = $2 and key = $3`, [
        pluginId,
        named("collection", collection),
        named("key", key),
      ]);
    },
    async list(collection) {
      const rows = await db.rows<Row>(
        `select key, value from plugin_storage where plugin_id = $1 and collection = $2 order by key limit ${MAX_LIST}`,
        [pluginId, named("collection", collection)],
      );
      return rows.map((row) => ({ key: String(row.key), value: parse(row.value) }));
    },
  };
}

/** Everything a plugin stored, removed when it is uninstalled. */
export async function clearPluginStorage(db: Db, pluginId: string): Promise<void> {
  await db.rows(`delete from plugin_storage where plugin_id = $1`, [pluginId]);
}

function parse(value: unknown): unknown {
  if (typeof value !== "string") return value;
  try {
    return JSON.parse(value);
  } catch {
    return value;
  }
}
