// Loaded before this package's tests. The contracts know no harness by name:
// harnesses are plugins. Tests that check the contracts against real harness
// data get the built-in definitions from the plugins' own definition files.
import { existsSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { setHarnessDefinitions, type HarnessDefinition } from "./harnesses";

const plugins = fileURLToPath(new URL("../../../plugins", import.meta.url));
const isDefinition = (value: unknown): value is HarnessDefinition =>
  typeof value === "object" && value !== null && typeof (value as HarnessDefinition).id === "string" && Array.isArray((value as HarnessDefinition).binaries);

const definitions: HarnessDefinition[] = [];
for (const folder of readdirSync(plugins).sort()) {
  const file = path.join(plugins, folder, "definition.ts");
  if (!existsSync(file)) continue;
  const exported = Object.values((await import(pathToFileURL(file).href)) as Record<string, unknown>);
  definitions.push(...exported.flatMap((value) => (Array.isArray(value) ? value : [value])).filter(isDefinition));
}
setHarnessDefinitions(definitions);
