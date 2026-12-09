// The built-in harness definitions, read from the repository's plugins. The
// contracts know no harness by name: each harness plugin declares its own as
// data in `plugins/<plugin>/definition.json` (one definition or a list), which
// the Rust server and worker compile in. Node only: tests and the fixture
// script load these to check the contracts against real harness data.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { setHarnessDefinitions, type HarnessDefinition } from "./harnesses";

/** The repository's `plugins/` folder: one folder per built-in plugin. */
export const BUILTIN_PLUGINS_DIR = fileURLToPath(new URL("../../../plugins", import.meta.url));

/** Every definition the built-in plugins declare, in folder order. */
export function builtinHarnessDefinitions(): HarnessDefinition[] {
  return readdirSync(BUILTIN_PLUGINS_DIR)
    .sort()
    .flatMap((folder) => {
      const file = path.join(BUILTIN_PLUGINS_DIR, folder, "definition.json");
      if (!existsSync(file)) return [];
      const value = JSON.parse(readFileSync(file, "utf8")) as HarnessDefinition | HarnessDefinition[];
      return Array.isArray(value) ? value : [value];
    });
}

/** Put the built-in harnesses in effect, as the server has them once its plugins have started. */
export function useBuiltinHarnesses(): void {
  setHarnessDefinitions(builtinHarnessDefinitions());
}
