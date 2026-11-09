import type { ProjectIntegrationProvider } from "@autopilot/contracts";
import { githubIntegrationDriver } from "./github";
import { linearIntegrationDriver } from "./linear";
import type { ProjectIntegrationDriver } from "./project-integrations";

/**
 * Tracker integration registry.
 *
 * The storage, command and read-model layers stay provider-neutral; a tracker
 * is added by registering a driver here. Keeping the map in one small module
 * (rather than importing every driver at each call site) is what makes
 * "Unsupported integration provider" a deliberate answer instead of a crash.
 */
const drivers = new Map<string, ProjectIntegrationDriver>([
  ["linear", linearIntegrationDriver as ProjectIntegrationDriver],
  ["github", githubIntegrationDriver as ProjectIntegrationDriver],
]);

export function integrationDriver(provider: string): ProjectIntegrationDriver | undefined {
  return drivers.get(provider);
}

export function integrationProviders(): ProjectIntegrationProvider[] {
  return Array.from(drivers.keys()) as ProjectIntegrationProvider[];
}

export function integrationProviderLabel(provider: string): string {
  return drivers.get(provider)?.label ?? provider;
}
