import { HARNESS_DEFINITIONS } from "@autopilot/contracts";

const SCRIPTED = "scripted";

/**
 * What a runtime reported, cut down to the harnesses in effect here. A worker
 * loads every harness plugin it has; which of them are offered is decided by
 * the plugins turned on at the control plane, so a report about any other
 * harness is dropped wherever capabilities are read. The stored report is
 * left whole, so turning a plugin back on needs no new report.
 */
export function offeredCapabilities(reported: unknown): Record<string, any> {
  const parsed = typeof reported === "string" ? JSON.parse(reported) : reported;
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
  const caps = parsed as Record<string, any>;
  const harnessIds = new Set(HARNESS_DEFINITIONS.map((definition) => definition.id));
  const adapters = new Set<string>([SCRIPTED]);
  for (const definition of HARNESS_DEFINITIONS) if (definition.adapter) adapters.add(definition.adapter);
  const keep = <T>(list: unknown, offered: (entry: T) => boolean): T[] | undefined =>
    Array.isArray(list) ? (list as T[]).filter(offered) : undefined;
  const out = { ...caps };
  const set = (key: string, value: unknown[] | undefined) => {
    if (value) out[key] = value;
  };
  set("adapters", keep<unknown>(caps.adapters, (adapter) => adapters.has(String(adapter))));
  set("harnesses", keep<{ id?: unknown }>(caps.harnesses, (harness) => harnessIds.has(String(harness?.id))));
  set("instances", keep<{ harnessId?: unknown }>(caps.instances, (instance) => harnessIds.has(String(instance?.harnessId))));
  set(
    "configCandidates",
    keep<{ harnessId?: unknown }>(caps.configCandidates, (candidate) => harnessIds.has(String(candidate?.harnessId))),
  );
  return out;
}
