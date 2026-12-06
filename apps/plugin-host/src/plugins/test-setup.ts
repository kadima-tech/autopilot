// Loaded before the API's tests: puts the built-in harnesses in effect, as
// the control plane has them once its plugins have started. Only harness
// definitions are registered here, because they need no database; a test
// that needs a tracker, a forge or a plugin tool calls `startBuiltinPlugins`.
import { setHarnessDefinitions, type HarnessDefinition } from "@autopilot/contracts";
import { existsSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { builtinServerPlugins } from "./builtins";
import type { TrustedHost, TrustedPlugin } from "./trusted";

const definitions: HarnessDefinition[] = [];
const ignore = { register() {} };
for (const plugin of builtinServerPlugins()) {
  // A harness plugin declares its harnesses as data (definition.json, which
  // the Rust worker compiles in too); the rest need the database.
  if (!existsSync(path.join(plugin.dir, "definition.json")) || !plugin.manifest.server) continue;
  const module = (await import(pathToFileURL(path.join(plugin.dir, plugin.manifest.server.entry)).href)) as {
    default: TrustedPlugin;
  };
  await module.default.setup({
    plugin: { id: plugin.manifest.id, version: plugin.manifest.version },
    harnesses: { define: (definition: HarnessDefinition) => void definitions.push(definition) },
    tools: ignore,
    trackers: ignore,
    forges: ignore,
    log() {},
  } as unknown as TrustedHost);
}
setHarnessDefinitions(definitions);
