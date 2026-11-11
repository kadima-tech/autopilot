import { projectAllowsHarness, projectHarnessModel, type HarnessModelCatalog, type ProjectHarnessPolicy } from "@autopilot/contracts";
import { catalogForAdapter, catalogsFromRuntimes, defaultModelFor, validateModelChoice } from "../model-selection";
import type { HarnessPolicySpec } from "./specs";

export interface HarnessReport {
  status: string;
  detail: string;
  hasAdapter: boolean;
}

/** What the online fleet reported, in detection order (most recently seen runtime first). */
export interface HarnessAvailability {
  ready: Map<string, { runtimeName: string }>;
  /** Keyed by harness id and adapter id, so a request for either name gets an accurate explanation. */
  reported: Map<string, HarnessReport>;
  catalogs: Map<string, HarnessModelCatalog>;
}

export interface RuntimeRow {
  name?: unknown;
  capabilities?: unknown;
}

export function harnessAvailability(runtimes: RuntimeRow[]): HarnessAvailability {
  const ready = new Map<string, { runtimeName: string }>();
  const reported = new Map<string, HarnessReport>();
  for (const runtime of runtimes) {
    const caps = (typeof runtime.capabilities === "string"
      ? JSON.parse(runtime.capabilities)
      : runtime.capabilities) ?? {};
    for (const adapter of Array.isArray(caps.adapters) ? caps.adapters : []) {
      if (adapter === "scripted") continue;
      if (!ready.has(adapter)) ready.set(adapter, { runtimeName: String(runtime.name ?? "") });
    }
    for (const harness of Array.isArray(caps.harnesses) ? caps.harnesses : []) {
      if (!harness?.id) continue;
      const entry = {
        status: String(harness.status ?? "missing"),
        detail: String(harness.detail ?? ""),
        hasAdapter: Boolean(harness.adapter),
      };
      reported.set(harness.id, entry);
      if (harness.adapter) reported.set(harness.adapter, entry);
    }
  }
  return { ready, reported, catalogs: catalogsFromRuntimes(runtimes) };
}

export interface HarnessCandidate {
  adapter: string;
  /** Display name, when the surface knows one (design). */
  name?: string;
  runtimeName?: string;
  /** Overrides the fleet catalog for this harness. */
  catalog?: HarnessModelCatalog;
}

/**
 * Narrows the candidates to those that qualify for the turn. It may replace
 * them outright when the surface probes readiness itself (design).
 */
export type HarnessQualifier = (available: HarnessCandidate[]) => HarnessCandidate[];

export interface HarnessRequest {
  /** Per-turn harness override. */
  adapter?: string;
  model?: string;
  /** A harness/model pinned in the surface's own settings (the PM settings). */
  surface?: { adapter?: string | null; model?: string | null };
  /** The previous turn's routing, for surfaces that inherit it on follow-ups. */
  previous?: { adapter: string | null; model: string | null };
  /** Free-form labels the surface's reason messages use. */
  context?: Record<string, string>;
}

export type HarnessSource =
  | "override"
  | "scripted-override"
  | "surface"
  | "project-default"
  | "fallback"
  | "scripted-fallback"
  | "inherited";

export interface HarnessResolution {
  adapter: string;
  /** Null only when the spec leaves an unset model to the harness. */
  model: string | null;
  reason: string;
  source: HarnessSource;
  /** Why a follow-up did not keep the previous turn's harness, for the transcript. */
  notice?: string;
}

export type HarnessResolutionResult = HarnessResolution | { error: string };

function savedModel(spec: HarnessPolicySpec, policy: ProjectHarnessPolicy, request: HarnessRequest, adapter: string) {
  if (!spec.applyProjectModel) return undefined;
  const surface = request.surface;
  // A model saved for the surface belongs to the harness it was saved for.
  if (surface?.model && (!surface.adapter || surface.adapter === adapter)) return surface.model;
  return projectHarnessModel(policy, adapter) ?? undefined;
}

/**
 * Pick the harness and model for one turn of a chat surface.
 *
 * Precedence: inherited follow-up (while the project still allows it), per-turn override, surface pin, project
 * default, then the spec's fallback order over the remaining candidates.
 */
export function resolveHarness(
  spec: HarnessPolicySpec,
  policy: ProjectHarnessPolicy,
  request: HarnessRequest,
  availability: HarnessAvailability,
  qualify?: HarnessQualifier,
): HarnessResolutionResult {
  const messages = spec.messages;

  if (spec.inheritFromPreviousTurn && request.previous) {
    const adapter = request.previous.adapter ?? "scripted";
    if (projectAllowsHarness(policy, adapter)) {
      const model =
        request.previous.model ?? (adapter === "scripted" ? "scripted/deterministic" : `${adapter}/default`);
      return { adapter, model, reason: messages.reason({ source: "inherited", adapter, policy }), source: "inherited" };
    }
    const fresh = resolveFresh(spec, policy, { ...request, previous: undefined }, availability, qualify);
    if ("error" in fresh) return fresh;
    return { ...fresh, notice: messages.inheritanceDropped({ previous: adapter, adapter: fresh.adapter }) };
  }
  return resolveFresh(spec, policy, request, availability, qualify);
}

function resolveFresh(
  spec: HarnessPolicySpec,
  policy: ProjectHarnessPolicy,
  request: HarnessRequest,
  availability: HarnessAvailability,
  qualify?: HarnessQualifier,
): HarnessResolutionResult {
  const messages = spec.messages;
  if (spec.qualify && !qualify) throw new Error(`The ${spec.surface} harness spec needs a qualifier`);
  const available: HarnessCandidate[] = Array.from(availability.ready.entries())
    .filter(([adapter]) => projectAllowsHarness(policy, adapter))
    .map(([adapter, target]) => ({ adapter, runtimeName: target.runtimeName }));
  const candidates = qualify ? qualify(available) : available;
  const find = (adapter: string) => candidates.find((candidate) => candidate.adapter === adapter);

  const pick = (candidate: HarnessCandidate, source: HarnessSource): HarnessResolutionResult => {
    const catalog = candidate.catalog ?? catalogForAdapter(availability.catalogs, candidate.adapter);
    const requested = source === "override" || !spec.requestModelNeedsOverride ? request.model : undefined;
    const validation = validateModelChoice(
      candidate.adapter,
      requested ?? savedModel(spec, policy, request, candidate.adapter) ?? "",
      catalog,
    );
    if (!validation.ok) {
      return { error: messages.modelInvalid({ source: requested ? "request" : "saved", error: validation.error }) };
    }
    const model =
      validation.choice?.model ?? (spec.defaultModelWhenUnset ? defaultModelFor(candidate.adapter, catalog) : null);
    return {
      adapter: candidate.adapter,
      model,
      reason: messages.reason({ source, adapter: candidate.adapter, candidate, policy, context: request.context }),
      source,
    };
  };

  if (spec.allowPerTurnOverride && request.adapter) {
    const adapter = request.adapter;
    if (spec.scriptedFallback && adapter === "scripted") {
      return {
        adapter,
        model: request.model ?? "scripted/deterministic",
        reason: messages.reason({ source: "scripted-override", adapter, policy }),
        source: "scripted-override",
      };
    }
    const candidate = find(adapter);
    if (!candidate) return { error: messages.overrideUnavailable({ adapter, policy, availability, candidates }) };
    return pick(candidate, "override");
  }

  if (spec.surfacePin && request.surface?.adapter) {
    const candidate = find(request.surface.adapter);
    if (!candidate) return { error: messages.surfaceUnavailable(request.surface.adapter) };
    return pick(candidate, "surface");
  }

  // The project default is a preference, not a hard gate: offline, it falls through.
  const preferred = policy.defaultHarness;
  if (preferred && preferred !== "scripted" && projectAllowsHarness(policy, preferred)) {
    const candidate = find(preferred);
    if (candidate) return pick(candidate, "project-default");
  }

  const ordered = spec.fallbackOrder.map(find).find((candidate) => candidate !== undefined) ?? candidates[0];
  if (ordered) return pick(ordered, "fallback");

  // With an explicit assignment an empty fleet is a configuration problem, not
  // a reason to quietly run the deterministic test double.
  if (spec.scriptedFallback && policy.allowedHarnesses === null) {
    return {
      adapter: "scripted",
      model: "scripted/deterministic",
      reason: messages.reason({ source: "scripted-fallback", adapter: "scripted", policy }),
      source: "scripted-fallback",
    };
  }
  return { error: messages.noneAvailable(policy) };
}

export interface HarnessProfileLike {
  harnessId: string;
  settings: Record<string, unknown>;
}

export type HarnessAccountResult<P> =
  | { profileId: string | null; profile: P | null; sandboxRequested: boolean }
  | { error: string };

/**
 * Resolve the account (harness profile) a turn runs under: an explicit
 * per-turn profile wins, otherwise the project's account for the harness.
 */
export async function resolveHarnessAccount<P extends HarnessProfileLike>(
  spec: HarnessPolicySpec,
  input: { adapter: string; explicitProfileId?: string | null; projectProfileId: string | null },
  load: (profileId: string) => Promise<P | null>,
): Promise<HarnessAccountResult<P>> {
  const explicit = Boolean(input.explicitProfileId);
  const profileId = input.explicitProfileId || input.projectProfileId;
  if (!profileId) return { profileId: null, profile: null, sandboxRequested: false };
  const profile = await load(profileId);
  if (!profile) return { error: spec.messages.accountMissing({ adapter: input.adapter, explicit }) };
  if (profile.harnessId !== input.adapter) {
    return { error: spec.messages.accountMismatch({ adapter: input.adapter, profileHarness: profile.harnessId, explicit }) };
  }
  const sandboxRequested = profile.settings?.openshell === true || String(profile.settings?.openshell ?? "") === "true";
  if (sandboxRequested && !spec.allowOpenShell) return { error: spec.messages.openShellRefused };
  return { profileId, profile, sandboxRequested };
}
