/*
 * The harness registry: every harness in effect, in catalog order.
 *
 * A harness is a plugin. Its definition is registered when the plugin is in
 * effect, on the control plane and on each worker, so this package knows no
 * harness by name: every table that lists harnesses is read from the registry
 * when it is needed.
 */

import type { HarnessDefinition } from "./types";

export * from "./types";

/**
 * The harnesses in effect, in catalog order. This one array is the registry:
 * `setHarnessDefinitions` replaces its contents in place, so everything that
 * reads it (here and in the API and worker) sees the current set. Nothing
 * may copy it or compute a table from it at import time.
 */
export const HARNESS_DEFINITIONS: HarnessDefinition[] = [];

/**
 * Adapters in default chat fallback order: ranked harnesses first, then the
 * rest of the catalog in order.
 */
export function harnessFallbackOrder(): string[] {
  const driven = HARNESS_DEFINITIONS.filter((definition) => definition.adapter);
  const ranked = driven
    .filter((definition) => definition.fallbackRank !== undefined)
    .sort((a, b) => (a.fallbackRank ?? 0) - (b.fallbackRank ?? 0));
  return [...new Set([...ranked, ...driven].map((definition) => definition.adapter as string))];
}
