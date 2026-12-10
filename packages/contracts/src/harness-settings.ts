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
