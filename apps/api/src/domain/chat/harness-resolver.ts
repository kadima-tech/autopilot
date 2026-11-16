import { offeredCapabilities } from "../runtime-capabilities";
import { projectAllowsHarness, projectHarnessAccount, projectHarnessModel, type HarnessModelCatalog, type ProjectHarnessPolicy } from "@autopilot/contracts";
import { catalogForAdapter, catalogsFromRuntimes, defaultModelFor, validateModelChoice } from "../model-selection";
import type { HarnessAccounts } from "../accounts";
import type { HarnessPolicySpec } from "./specs";

export interface HarnessReport {
  status: string;
  detail: string;
  hasAdapter: boolean;
}

/** What the online fleet reported, in detection order (most recently seen runtime first). */
export interface HarnessAvailability {
  /** Harnesses a run can use: an online runtime drives it and it has a configured account. */
  ready: Map<string, { runtimeName: string }>;
  /** Harnesses an online runtime drives that have no configured account, so nothing may run on them. */
  withoutAccount: Set<string>;
  /** Keyed by harness id and adapter id, so a request for either name gets an accurate explanation. */
  reported: Map<string, HarnessReport>;
  catalogs: Map<string, HarnessModelCatalog>;
}

export interface RuntimeRow {
  name?: unknown;
  capabilities?: unknown;
}

export function harnessAvailability(runtimes: RuntimeRow[], accounts: HarnessAccounts): HarnessAvailability {
  const ready = new Map<string, { runtimeName: string }>();
  const withoutAccount = new Set<string>();
  const reported = new Map<string, HarnessReport>();
  for (const runtime of runtimes) {
    const caps = offeredCapabilities(runtime.capabilities);
    for (const adapter of Array.isArray(caps.adapters) ? caps.adapters : []) {
      if (adapter === "scripted") continue;
      if (!accounts.get(adapter)?.length) withoutAccount.add(adapter);
      else if (!ready.has(adapter)) ready.set(adapter, { runtimeName: String(runtime.name ?? "") });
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
  return { ready, withoutAccount, reported, catalogs: catalogsFromRuntimes(runtimes) };
}

/** Why nothing can run on a harness that has no configured account. */
export const accountRequired = (adapter: string) =>
  `"${adapter}" has no account set up. Add one in Settings → Accounts, then try again.`;

/** Why a chosen account cannot be used: it has no working stored credential. */
export const accountNotConfigured = (adapter: string) =>
  `The account chosen for "${adapter}" has no working stored credential, so it cannot be relied on. ` +
  "Finish setting it up in Settings → Accounts, or choose another account.";

/** Why a run queued before accounts were required cannot start. */
export const queuedWithoutAccount = (adapter: string) =>
  `This run was queued without an account for "${adapter}". Send it again to run on a configured account.`;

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
  /**
   * Where the model came from. `default` is the only source a router may
   * replace; an explicit request or a saved/project choice always wins.
   */
  modelSource: ModelSource;
  /** The live catalog used to validate the choice, when one was available. */
  catalog?: HarnessModelCatalog;
  /** Why a follow-up did not keep the previous turn's harness, for the transcript. */
  notice?: string;
}

export type ModelSource = "request" | "surface" | "saved" | "default" | "inherited";

export type HarnessResolutionResult = HarnessResolution | { error: string };

function savedModel(
  policy: ProjectHarnessPolicy,
  request: HarnessRequest,
  adapter: string,
): { value: string; source: "surface" | "saved" } | null {
  const surface = request.surface;
  // A model saved for the surface belongs to the harness it was saved for.
  if (surface?.model && (!surface.adapter || surface.adapter === adapter)) {
    return { value: surface.model, source: "surface" };
  }
  const saved = projectHarnessModel(policy, adapter);
  return saved ? { value: saved, source: "saved" } : null;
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
      // No model leaves it to the harness; "<adapter>/default" is not a model OpenCode accepts.
      const model = request.previous.model || (adapter === "scripted" ? "scripted/deterministic" : null);
      return {
        adapter,
        model,
        reason: messages.reason({ source: "inherited", adapter, policy }),
        source: "inherited",
        modelSource: "inherited",
      };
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
    const requested = request.model?.trim() ? request.model : undefined;
    const saved = requested ? null : savedModel(policy, request, candidate.adapter);
    const validation = validateModelChoice(
      candidate.adapter,
      requested ?? saved?.value ?? "",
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
      modelSource: requested ? "request" : (saved?.source ?? "default"),
      catalog,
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
        modelSource: request.model ? "request" : "default",
      };
    }
    const candidate = find(adapter);
    if (!candidate && availability.withoutAccount.has(adapter) && projectAllowsHarness(policy, adapter)) {
      return { error: accountRequired(adapter) };
    }
    if (!candidate) return { error: messages.overrideUnavailable({ adapter, policy, availability, candidates }) };
    return pick(candidate, "override");
  }

  if (spec.surfacePin && request.surface?.adapter) {
    const candidate = find(request.surface.adapter);
    if (!candidate && availability.withoutAccount.has(request.surface.adapter)) {
      return { error: accountRequired(request.surface.adapter) };
    }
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
      modelSource: "default",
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
 * per-turn profile wins, then the project's account for the harness, then
 * the harness's first configured account. A run always has a configured
 * account; only the scripted test double has none.
 */
export async function resolveHarnessAccount<P extends HarnessProfileLike>(
  spec: HarnessPolicySpec,
  input: { adapter: string; explicitProfileId?: string | null; projectProfileId: string | null },
  load: (profileId: string) => Promise<P | null>,
  accounts: HarnessAccounts,
): Promise<HarnessAccountResult<P>> {
  const explicit = Boolean(input.explicitProfileId);
  const configured = accounts.get(input.adapter) ?? [];
  const profileId = input.explicitProfileId || input.projectProfileId || configured[0] || null;
  if (!profileId) {
    if (input.adapter === "scripted") return { profileId: null, profile: null, sandboxRequested: false };
    return { error: accountRequired(input.adapter) };
  }
  const profile = await load(profileId);
  if (!profile) return { error: spec.messages.accountMissing({ adapter: input.adapter, explicit }) };
  if (profile.harnessId !== input.adapter) {
    return { error: spec.messages.accountMismatch({ adapter: input.adapter, profileHarness: profile.harnessId, explicit }) };
  }
  // The scripted double runs without a credential, so any profile of its own will do.
  if (input.adapter !== "scripted" && !configured.includes(profileId)) return { error: accountNotConfigured(input.adapter) };
  const sandboxRequested = profile.settings?.openshell === true || String(profile.settings?.openshell ?? "") === "true";
  if (sandboxRequested && !spec.allowOpenShell) return { error: spec.messages.openShellRefused };
  return { profileId, profile, sandboxRequested };
}

/**
 * Whether a turn may run on `adapter` with `profileId`: the project still
 * allows the harness and the account still exists, belongs to it and suits the
 * surface. Used at send and again at lease time, since either can change
 * while a turn waits in the queue.
 */
export async function checkHarnessAccess<P extends HarnessProfileLike>(
  spec: HarnessPolicySpec,
  policy: ProjectHarnessPolicy,
  input: { adapter: string; profileId: string | null },
  load: (profileId: string) => Promise<P | null>,
  accounts: HarnessAccounts,
): Promise<HarnessAccountResult<P>> {
  if (!projectAllowsHarness(policy, input.adapter)) return { error: spec.messages.notAllowed(input.adapter) };
  const projectProfileId = projectHarnessAccount(policy, input.adapter);
  const explicit = input.profileId !== null && input.profileId !== projectProfileId;
  return resolveHarnessAccount(
    spec,
    { adapter: input.adapter, explicitProfileId: explicit ? input.profileId : null, projectProfileId: explicit ? null : input.profileId },
    load,
    accounts,
  );
}

export const OPENSHELL_UNAVAILABLE =
  "This profile requests an OpenShell sandbox, but no online runtime reports a usable OpenShell gateway. " +
  "Install it from the harness panel's OpenShell row (or run NVIDIA's installer and confirm " +
  "`openshell status` succeeds), or turn the setting off.";

/** OpenShell is a machine capability, not a harness: some online runtime must report a ready gateway. */
export function openShellAvailable(runtimes: RuntimeRow[]): boolean {
  return runtimes.some((runtime) => {
    const caps = (typeof runtime.capabilities === "string" ? JSON.parse(runtime.capabilities) : runtime.capabilities) ?? {};
    return caps.sandbox?.status === "ready";
  });
}
