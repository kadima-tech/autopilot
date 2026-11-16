import type { HarnessDefinition } from "@autopilot/contracts";
import type { Adapter } from "../adapters/types";
import type { WorkerHarnessModule } from "./types";

export type { WorkerHarnessModule } from "./types";

/**
 * The worker's half of every harness in effect, by adapter id. Worker plugins
 * fill it (`plugins.ts`); nothing here names a harness.
 */
let modules = new Map<string, WorkerHarnessModule>();

/** Replace the harness modules in effect. */
export function setWorkerHarnessModules(next: readonly WorkerHarnessModule[]): void {
  modules = new Map(next.map((module) => [module.id, module]));
}

/**
 * What is wrong between the definitions and the modules, or null. A harness
 * that declares an adapter needs a module to run it, and a module needs a
 * definition to be offered at all; either gap would otherwise surface as a
 * run that cannot start.
 */
export function workerHarnessProblem(
  definitions: readonly HarnessDefinition[],
  next: readonly WorkerHarnessModule[],
): string | null {
  const ids = new Set(next.map((module) => module.id));
  for (const definition of definitions) {
    if (definition.adapter && !ids.has(definition.adapter)) {
      return `Harness ${definition.id} declares adapter ${definition.adapter}, but no worker module provides it.`;
    }
  }
  for (const module of next) {
    if (!definitions.some((definition) => definition.adapter === module.id)) {
      return `Worker harness module ${module.id} has no harness definition.`;
    }
  }
  return null;
}

export function workerHarness(id: string): WorkerHarnessModule | null {
  return modules.get(id) ?? null;
}

export function harnessAdapters(): Record<string, Adapter> {
  return Object.fromEntries([...modules.values()].map((module) => [module.id, module.adapter]));
}
