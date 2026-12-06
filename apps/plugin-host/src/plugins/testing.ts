import type { PluginStorage } from "@autopilot/plugin-api";
import type { Db } from "../db";
import { PluginRuntime } from "./runtime";
import { STORAGE_NAME } from "./storage";

/**
 * Put the built-in plugins in effect for a test: their trackers, forges and
 * tools are registered as they are when the control plane starts. Their HTTP
 * routes are not served, since there is no server here.
 */
export async function startBuiltinPlugins(db: Db): Promise<PluginRuntime> {
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {} });
  await runtime.reload();
  return runtime;
}

/** A request a plugin's faked forge or tracker received: where, how, and the JSON it was sent. */
export interface SentRequest {
  url: string;
  method: string;
  body: unknown;
}

/** A plugin's storage kept in memory, for a test that calls a plugin's handlers directly. */
export function memoryStorage(): PluginStorage {
  const data = new Map<string, unknown>();
  // Names are checked as the host checks them.
  const key = (collection: string, id: string) => {
    for (const name of [collection, id]) if (!STORAGE_NAME.test(name)) throw new Error(`Not a storage name: ${name}`);
    return `${collection}/${id}`;
  };
  return {
    async get(collection, id) {
      return structuredClone(data.get(key(collection, id)) ?? null);
    },
    async put(collection, id, value) {
      data.set(key(collection, id), structuredClone(value));
    },
    async delete(collection, id) {
      data.delete(key(collection, id));
    },
    async list(collection) {
      return [...data].filter(([k]) => k.startsWith(`${collection}/`)).map(([k, value]) => ({ key: k.slice(collection.length + 1), value }));
    },
  };
}
