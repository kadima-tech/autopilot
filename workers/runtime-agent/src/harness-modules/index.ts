import { HARNESS_DEFINITIONS } from "@autopilot/contracts";
import type { Adapter } from "../adapters/types";
import { antigravityModule } from "./antigravity";
import { claudeModule } from "./claude";
import { codexModule } from "./codex";
import { dshModule } from "./dsh";
import { grokModule } from "./grok";
import { opencodeModule } from "./opencode";
import type { WorkerHarnessModule } from "./types";

export type { WorkerHarnessModule } from "./types";

/**
 * The worker side of every harness that has an adapter. Adding a harness means
 * adding its module here beside its `HarnessDefinition` in contracts.
 */
export const WORKER_HARNESS_MODULES: readonly WorkerHarnessModule[] = [
  opencodeModule,
  claudeModule,
  codexModule,
  antigravityModule,
  grokModule,
  dshModule,
];

const BY_ID = new Map(WORKER_HARNESS_MODULES.map((module) => [module.id, module]));

// A definition that names an adapter must have a module that drives it, and a
// module must belong to a declared harness; a mismatch is a startup error.
for (const definition of HARNESS_DEFINITIONS) {
  if (definition.adapter && !BY_ID.has(definition.adapter)) {
    throw new Error(`Harness ${definition.id} declares adapter ${definition.adapter}, but the worker has no module for it.`);
  }
}
for (const module of WORKER_HARNESS_MODULES) {
  if (!HARNESS_DEFINITIONS.some((definition) => definition.adapter === module.id)) {
    throw new Error(`Worker harness module ${module.id} has no HarnessDefinition in contracts.`);
  }
}

export function workerHarness(id: string): WorkerHarnessModule | null {
  return BY_ID.get(id) ?? null;
}

/** Every harness adapter by name. */
export function harnessAdapters(): Record<string, Adapter> {
  return Object.fromEntries(WORKER_HARNESS_MODULES.map((module) => [module.id, module.adapter]));
}
