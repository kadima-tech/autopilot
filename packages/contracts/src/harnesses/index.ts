/*
 * The harness registry: every harness Autopilot knows, in catalog order.
 *
 * Adding a harness means adding its module here (and its worker adapter);
 * every table that used to list harnesses by name is derived from this list.
 */

import { antigravity } from "./antigravity";
import { claude } from "./claude";
import { codex } from "./codex";
import { DETECTION_ONLY_HARNESSES } from "./detection-only";
import { dsh } from "./dsh";
import { grok } from "./grok";
import { opencode } from "./opencode";
import type { HarnessCredentialMethod, HarnessDefinition } from "./types";

export * from "./types";

export const HARNESS_DEFINITIONS: readonly HarnessDefinition[] = [
  opencode,
  claude,
  codex,
  antigravity,
  grok,
  dsh,
  ...DETECTION_ONLY_HARNESSES,
];

const BY_ID = new Map(HARNESS_DEFINITIONS.map((definition) => [definition.id, definition]));

export function harnessDefinition(id: unknown): HarnessDefinition | null {
  return typeof id === "string" ? (BY_ID.get(id) ?? null) : null;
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
  const definition = BY_ID.get(id);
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
  return BY_ID.get(id)?.credentials?.find((method) => method.storage === "broker") ?? null;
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
