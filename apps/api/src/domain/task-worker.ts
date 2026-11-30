/*
 * One ticket's worker harness/account/model choice.
 *
 * The shipped harness catalog, project worker settings, account state and
 * harness resolver are the only sources here. A ticket stores an explicit
 * choice; when it has none the project worker default applies and is shown as
 * such. An explicit choice is never replaced by that default: if it cannot run,
 * the ticket reports what is missing and where to fix it.
 */

import {
  PlanningSettingsSchema,
  harnessDefinition,
  type PlanningSettings,
  type ProjectHarnessPolicy,
  type ProjectTaskWorkerChoice,
} from "@autopilot/contracts";
import type { Db } from "../db";
import {
  accountNotConfigured,
  accountRequired,
  harnessAvailability,
  resolveHarness,
  type HarnessAvailability,
} from "./chat/harness-resolver";
import { HARNESS_SPECS } from "./chat/specs";
import { configuredAccounts, type HarnessAccounts } from "./accounts";

type Row = Record<string, any>;

function parseJson(value: unknown): Record<string, any> {
  if (value && typeof value === "object" && !Array.isArray(value)) return value as Record<string, any>;
  if (typeof value !== "string") return {};
  try {
    const parsed = JSON.parse(value);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

/** The project's planning settings, with the schema's defaults for old projects. */
export function planningSettingsFrom(configuration: unknown): PlanningSettings {
  const parsed = PlanningSettingsSchema.safeParse(parseJson(configuration).planning ?? {});
  return parsed.success ? parsed.data : PlanningSettingsSchema.parse({});
}

export interface StoredTaskWorker {
  adapter: string;
  model: string | null;
  profileId: string | null;
}

/** The explicit choice stored on a ticket row, or null when it follows the project default. */
export function storedTaskWorker(row: Row): StoredTaskWorker | null {
  const adapter = typeof row.worker_adapter === "string" ? row.worker_adapter.trim() : "";
  if (!adapter) return null;
  return {
    adapter,
    model: typeof row.worker_model === "string" && row.worker_model.trim() ? row.worker_model.trim() : null,
    profileId:
      typeof row.worker_profile_id === "string" && row.worker_profile_id.trim()
        ? row.worker_profile_id.trim()
        : null,
  };
}

function harnessName(adapter: string): string {
  const definition = harnessDefinition(adapter);
  return definition?.name || definition?.shortName || adapter;
}

function workerLabel(adapter: string | null, model: string | null): string {
  if (!adapter) return "automatic routing";
  const name = harnessName(adapter);
  return model ? `${name} · ${model}` : `${name} · harness default`;
}

/** The project default a ticket without its own choice runs on. */
export function projectWorkerDefault(settings: PlanningSettings): ProjectTaskWorkerChoice["project"] {
  const adapter = settings.workerAdapter?.trim() || null;
  const model = adapter ? settings.workerModel?.trim() || null : null;
  return {
    adapter,
    model,
    profileId: null,
    label: adapter ? workerLabel(adapter, model) : "automatic routing",
  };
}

/** The honest "no project default configured" view, for a ticket without one. */
export function defaultTaskWorkerView(): ProjectTaskWorkerChoice {
  return {
    explicit: false,
    adapter: null,
    model: null,
    profileId: null,
    label: "Project default · automatic routing",
    blocking: null,
    project: { adapter: null, model: null, profileId: null, label: "automatic routing" },
  };
}

export interface TaskWorkerAvailability {
  availability: HarnessAvailability;
  accounts: HarnessAccounts;
}

/** Read the one fleet/account snapshot a page of tickets needs. */
export async function taskWorkerAvailability(db: Db): Promise<TaskWorkerAvailability> {
  const [runtimes, accounts] = await Promise.all([
    db.rows<Row>(`select name, capabilities from runtimes where status = 'online' order by last_seen desc`),
    configuredAccounts(db),
  ]);
  return { availability: harnessAvailability(runtimes, accounts), accounts };
}

/**
 * Whether an explicit harness/account/model choice can run now, through the
 * same resolver a run start uses: the harness must be installed on an online
 * runtime, allowed for the project, its model must be offered, and its
 * account must have a working credential. Returns the model the run uses, or
 * the sentence that names the missing piece. Never substitutes another harness.
 */
export function checkWorkerChoice(
  choice: { adapter: string; model: string | null; profileId: string | null },
  policy: ProjectHarnessPolicy,
  fleet: TaskWorkerAvailability,
): { adapter: string; model: string | null } | { error: string } {
  const resolved = resolveHarness(
    HARNESS_SPECS.workstream,
    policy,
    { adapter: choice.adapter, model: choice.model ?? undefined },
    fleet.availability,
  );
  if ("error" in resolved) return { error: resolved.error };
  if (resolved.adapter !== "scripted") {
    const configured = fleet.accounts.get(choice.adapter) ?? [];
    if (!configured.length) return { error: accountRequired(choice.adapter) };
    if (choice.profileId && !configured.includes(choice.profileId)) return { error: accountNotConfigured(choice.adapter) };
  }
  return { adapter: resolved.adapter, model: resolved.model };
}

/**
 * The ticket's choice as the task page reads it.
 *
 * An explicit choice is checked through the same resolver the run start uses:
 * the harness must be installed on an online runtime, allowed for the project,
 * its model must be offered, and its account must have a working credential.
 * The returned `blocking` names the missing piece and where to fix it.
 */
export function taskWorkerView(
  row: Row,
  settings: PlanningSettings,
  policy: ProjectHarnessPolicy,
  fleet: TaskWorkerAvailability,
): ProjectTaskWorkerChoice {
  const explicit = storedTaskWorker(row);
  const project = projectWorkerDefault(settings);
  if (!explicit) {
    return {
      explicit: false,
      adapter: project.adapter,
      model: project.model,
      profileId: project.profileId,
      label: `Project default · ${project.label}`,
      blocking: null,
      project,
    };
  }

  const checked = checkWorkerChoice(explicit, policy, fleet);
  const blocking = "error" in checked ? checked.error : null;
  return {
    explicit: true,
    adapter: explicit.adapter,
    model: explicit.model,
    profileId: explicit.profileId,
    label: workerLabel(explicit.adapter, explicit.model),
    blocking,
    project,
  };
}

/**
 * What a new run should route to: a request's explicit fields win, then the
 * ticket's saved choice, then the project worker default. The source is kept so
 * the run's routing record can say why it used what it used.
 */
export interface TaskWorkerRequest {
  adapter: string;
  model: string | null;
  profileId: string | null;
  source: "request" | "task" | "project";
}

export function taskWorkerRequest(
  row: Row | null,
  settings: PlanningSettings,
  request: { adapter?: string | null; model?: string | null; profileId?: string | null } = {},
): TaskWorkerRequest | null {
  const requestedAdapter = request.adapter?.trim() || "";
  if (requestedAdapter) {
    return {
      adapter: requestedAdapter,
      model: request.model?.trim() || null,
      profileId: request.profileId?.trim() || null,
      source: "request",
    };
  }
  const stored = row ? storedTaskWorker(row) : null;
  if (stored) return { ...stored, source: "task" };
  const project = projectWorkerDefault(settings);
  if (project.adapter) {
    return {
      adapter: project.adapter,
      model: project.model,
      profileId: project.profileId,
      source: "project",
    };
  }
  return null;
}
