import type { Db } from "../db";
import { PluginRuntime } from "./runtime";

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
