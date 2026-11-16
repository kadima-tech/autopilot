/*
 * The harness registry: every harness in effect, in catalog order.
 *
 * A harness is a plugin. Its definition is registered when the plugin is in
 * effect, on the control plane and on each worker, so this package knows no
 * harness by name: every table that lists harnesses is read from the registry
 * when it is needed.
 */

import type { HarnessCredentialMethod, HarnessDefinition } from "./types";

export * from "./types";

/**
 * The harnesses in effect, in catalog order. This one array is the registry:
 * `setHarnessDefinitions` replaces its contents in place, so everything that
 * reads it (here and in the API and worker) sees the current set. Nothing
 * may copy it or compute a table from it at import time.
 */
export const HARNESS_DEFINITIONS: HarnessDefinition[] = [];

let byId = new Map<string, HarnessDefinition>();

/**
 * Replace the harnesses in effect. Called when the plugins in effect change.
 * Catalog order is each definition's `catalogOrder`, then the order given.
 */
export function setHarnessDefinitions(definitions: readonly HarnessDefinition[]): void {
  const ordered = definitions
    .map((definition, index) => ({ definition, index }))
    .sort((a, b) => (a.definition.catalogOrder ?? Infinity) - (b.definition.catalogOrder ?? Infinity) || a.index - b.index)
    .map((entry) => entry.definition);
  HARNESS_DEFINITIONS.splice(0, HARNESS_DEFINITIONS.length, ...ordered);
  byId = new Map(ordered.map((definition) => [definition.id, definition]));
}

/** What is wrong with a set of definitions, or null: ids, names and adapters must be unique. */
export function harnessDefinitionsProblem(definitions: readonly HarnessDefinition[]): string | null {
  const names = new Set<string>();
  const adapters = new Set<string>();
  for (const definition of definitions) {
    for (const name of [definition.id, ...(definition.aliases ?? [])]) {
      if (names.has(name)) return `Two harnesses are named "${name}"`;
      names.add(name);
    }
    if (definition.adapter) {
      if (adapters.has(definition.adapter)) return `Two harnesses use the adapter "${definition.adapter}"`;
      adapters.add(definition.adapter);
    }
  }
  return null;
}

export function harnessDefinition(id: unknown): HarnessDefinition | null {
  return typeof id === "string" ? (byId.get(id) ?? null) : null;
}

/** The harness an id or one of its aliases names (case-insensitive). */
export function harnessByName(name: unknown): HarnessDefinition | null {
  if (typeof name !== "string") return null;
  const wanted = name.trim().toLowerCase();
  return (
    HARNESS_DEFINITIONS.find(
      (definition) => definition.id === wanted || (definition.aliases ?? []).includes(wanted),
    ) ?? null
  );
}

/** "Codex" for codex; the full name when a harness declares no short one. */
export function harnessShortName(id: string): string {
  const definition = byId.get(id);
  return definition?.shortName ?? definition?.name ?? id;
}

/** Every way to add an account, with the harness it belongs to. */
export function harnessCredentialMethods(): Array<HarnessCredentialMethod & { harnessId: string }> {
  return HARNESS_DEFINITIONS.flatMap((definition) =>
    (definition.credentials ?? []).map((method) => ({ ...method, harnessId: definition.id })),
  );
}

/** The broker method of a harness, if it has one. */
export function harnessBrokerMethod(id: string): HarnessCredentialMethod | null {
  return byId.get(id)?.credentials?.find((method) => method.storage === "broker") ?? null;
}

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
