/*
 * Harness settings: configured once globally, overridden per project.
 *
 * The install keeps one set of harness defaults (enabled harnesses, default
 * harness, account and model per harness, model auto-routing, how runs pay,
 * tool auto-approval). A project stores only the values it overrides. Every
 * surface reads the effective configuration from `effectiveProjectConfiguration`,
 * so a project that never set a value behaves exactly as the global setup says,
 * and an override wins until it is reset.
 *
 * Values projects stored before global defaults existed are, by this rule,
 * overrides: nothing needs migrating.
 */

import type { BillingMode } from "./credential-broker";
import { normalizeBillingMode } from "./credential-broker";

export const HARNESS_SETTING_KEYS = [
  "allowedHarnesses",
  "defaultHarness",
  "harnessAccounts",
  "harnessModels",
  "autoRouteModels",
  "billingMode",
  "autoApproveTools",
  "harnessFallback",
] as const;

export type HarnessSettingKey = (typeof HARNESS_SETTING_KEYS)[number];

export interface HarnessSettings {
  /** Harness adapters projects may use; absent means every ready harness. */
  allowedHarnesses?: string[];
  defaultHarness?: string;
  /** Account (profile id) per adapter. */
  harnessAccounts?: Record<string, string>;
  /** Model per adapter. */
  harnessModels?: Record<string, string>;
  autoRouteModels?: boolean;
  billingMode?: BillingMode;
  autoApproveTools?: boolean;
  /** Run on another allowed harness when the chosen one is unavailable; on unless turned off. */
  harnessFallback?: boolean;
}

/** Where an effective value came from. */
export type HarnessSettingSource = "project" | "global" | "default";

export interface EffectiveHarnessSettings {
  /** The project's configuration with every harness setting resolved. */
  configuration: Record<string, unknown>;
  sources: Record<HarnessSettingKey, HarnessSettingSource>;
}

/** Older names a stored configuration may use for the same setting. */
const ALIASES: Record<HarnessSettingKey, readonly string[]> = {
  allowedHarnesses: ["allowedHarnesses", "harnesses", "allowedAdapters"],
  defaultHarness: ["defaultHarness", "defaultAdapter"],
  harnessAccounts: ["harnessAccounts", "accounts"],
  harnessModels: ["harnessModels", "models"],
  autoRouteModels: ["autoRouteModels", "autoRoute"],
  billingMode: ["billingMode", "billing"],
  autoApproveTools: ["autoApproveTools"],
  harnessFallback: ["harnessFallback"],
};

const MAP_KEYS: ReadonlySet<HarnessSettingKey> = new Set(["harnessAccounts", "harnessModels"]);

function record(value: unknown): Record<string, unknown> {
  if (typeof value === "string") {
    try {
      return record(JSON.parse(value));
    } catch {
      return {};
    }
  }
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

/** A list, or a comma-separated string. An empty list is a real choice (none). */
function stringList(value: unknown): string[] | undefined {
  const raw = typeof value === "string" ? value.split(",") : Array.isArray(value) ? value : null;
  if (raw === null) return undefined;
  return [...new Set(raw.filter((entry): entry is string => typeof entry === "string").map((entry) => entry.trim()).filter(Boolean))];
}

/** Per-adapter values; an empty map sets nothing. */
function stringMap(value: unknown): Record<string, string> | undefined {
  const entries = Object.entries(record(value))
    .map(([key, entry]) => [key.trim(), typeof entry === "string" ? entry.trim() : ""] as const)
    .filter(([key, entry]) => key && entry);
  return entries.length ? Object.fromEntries(entries) : undefined;
}

function parseValue(key: HarnessSettingKey, value: unknown): unknown {
  switch (key) {
    case "allowedHarnesses":
      return stringList(value);
    case "defaultHarness":
      return typeof value === "string" && value.trim() ? value.trim() : undefined;
    case "harnessAccounts":
    case "harnessModels":
      return stringMap(value);
    case "autoRouteModels":
    case "autoApproveTools":
    case "harnessFallback":
      return typeof value === "boolean" ? value : undefined;
    case "billingMode":
      return normalizeBillingMode(value) ?? undefined;
  }
}

/** The harness settings a configuration sets, under their current names. */
export function pickHarnessSettings(configuration: unknown): HarnessSettings {
  const config = record(configuration);
  const out: Record<string, unknown> = {};
  for (const key of HARNESS_SETTING_KEYS) {
    for (const alias of ALIASES[key]) {
      if (!(alias in config)) continue;
      const value = parseValue(key, config[alias]);
      if (value !== undefined) {
        out[key] = value;
        break;
      }
    }
  }
  return out as HarnessSettings;
}

/** A configuration with its harness settings (and their old names) removed. */
export function withoutHarnessSettings(configuration: unknown): Record<string, unknown> {
  const out = { ...record(configuration) };
  for (const key of HARNESS_SETTING_KEYS) for (const alias of ALIASES[key]) delete out[alias];
  return out;
}

/**
 * Resolve a project's harness settings against the global defaults.
 *
 * A value the project sets wins; otherwise the global one; otherwise the key
 * stays absent and each reader applies its built-in default (every harness
 * allowed, auto-routing on, API credits, no auto-approval). Account and model
 * maps merge per harness, so a project can pin one harness's account and
 * inherit the rest; a project's harness list replaces the global one.
 */
export function effectiveProjectConfiguration(
  globalDefaults: HarnessSettings | null | undefined,
  projectConfiguration: unknown,
): EffectiveHarnessSettings {
  const own = pickHarnessSettings(projectConfiguration);
  const global = pickHarnessSettings(globalDefaults);
  const configuration = withoutHarnessSettings(projectConfiguration);
  const sources = {} as Record<HarnessSettingKey, HarnessSettingSource>;
  for (const key of HARNESS_SETTING_KEYS) {
    const mine = own[key];
    const theirs = global[key];
    if (mine !== undefined) {
      configuration[key] = MAP_KEYS.has(key) ? { ...(theirs as object | undefined), ...(mine as object) } : mine;
      sources[key] = "project";
    } else if (theirs !== undefined) {
      configuration[key] = theirs;
      sources[key] = "global";
    } else {
      sources[key] = "default";
    }
  }
  return { configuration, sources };
}

/** Validate global harness defaults; returns an error message or the clean value. */
export function parseHarnessDefaults(value: unknown): { ok: true; value: HarnessSettings } | { ok: false; error: string } {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return { ok: false, error: "harnessDefaults must be an object" };
  }
  const unknown = Object.keys(value).filter((key) => !(HARNESS_SETTING_KEYS as readonly string[]).includes(key));
  if (unknown.length) return { ok: false, error: `Unknown harness setting "${unknown[0]}"` };
  const picked = pickHarnessSettings(value);
  for (const key of Object.keys(value) as HarnessSettingKey[]) {
    const raw = (value as Record<string, unknown>)[key];
    if (raw !== null && raw !== undefined && picked[key] === undefined) {
      return { ok: false, error: `harnessDefaults.${key} has an invalid value` };
    }
  }
  return { ok: true, value: picked };
}
