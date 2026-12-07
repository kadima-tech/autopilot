import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { PluginManifest } from "@autopilot/contracts";
import { BUILTIN_PLUGINS_DIR } from "@autopilot/contracts/builtin-harnesses";

export interface BuiltinServerPlugin {
  manifest: PluginManifest;
  dir: string;
}

let cached: BuiltinServerPlugin[] | null = null;

/**
 * The built-in server plugins this host runs, read from each folder's
 * `plugin.json`. A native one (`server.runtime: "native"`) is compiled into
 * the Rust server and is not among them. A manifest that does not parse stops
 * the control plane: it is our own code, and starting without a harness or an
 * integration would be a silent loss.
 */
export function builtinServerPlugins(): BuiltinServerPlugin[] {
  if (cached) return cached;
  const found: BuiltinServerPlugin[] = [];
  if (existsSync(BUILTIN_PLUGINS_DIR)) {
    for (const name of readdirSync(BUILTIN_PLUGINS_DIR).sort()) {
      const file = path.join(BUILTIN_PLUGINS_DIR, name, "plugin.json");
      if (!existsSync(file)) continue;
      const manifest = PluginManifest.parse(JSON.parse(readFileSync(file, "utf8")));
      if (manifest.server?.runtime === "native") continue;
      found.push({ manifest, dir: path.join(BUILTIN_PLUGINS_DIR, name) });
    }
  }
  cached = found;
  return found;
}
