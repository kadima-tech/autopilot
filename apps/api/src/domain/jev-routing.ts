import {
  projectHarnessPolicy,
  type HarnessModel,
  type ProjectRoutingView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { newId } from "./ids";

/**
 * Jev is a decision model, not a chat endpoint.
 *
 * Evidence for this shape is the published API reference:
 *   POST https://thejevai.com/v1/systemone
 *   Authorization: Bearer <JEV_API_KEY>
 *   { state, model, questions: { id: { type, instructions, criteria } } }
 *   { code, data: { result: { answers: { id: { choice, confidence, ... } } } } }
 *
 * The endpoint is overridable (JEV_API_URL) so a self-hosted proxy or a test
 * double does not require a code change. The default is the documented
 * production endpoint, not a guess.
 */
export const DEFAULT_JEV_ENDPOINT = "https://thejevai.com/v1/systemone";
export const DEFAULT_JEV_MODEL = "typesafe/jev-1.14";
export const DEFAULT_JEV_TIMEOUT_MS = 2_500;
/** Jev's documented request limit is 8 questions and 32 KiB of JSON. */
const MAX_CANDIDATES = 60;
const MAX_PROMPT_CHARS = 6_000;
const MAX_TEXT_CHARS = 400;
const MAX_TIMEOUT_MS = 10_000;
const MIN_TIMEOUT_MS = 250;

const TASK_KINDS: Record<string, string> = {
  implementation: "implementation",
  debugging: "debugging",
  review: "review",
  refactor: "refactor",
  documentation: "documentation",
  investigation: "investigation",
  other: "other",
};

export type JevFailureCode =
  | "unconfigured"
  | "no_models"
  | "timeout"
  | "unreachable"
  | "invalid_key"
  | "rate_limited"
  | "http_error"
  | "invalid_response"
  | "unsupported";

export type JevChoice =
  | {
      ok: true;
      /** Native model id as the harness catalog reports it. */
      model: string;
      label: string;
      kind: string;
      confidence: number | null;
      reason: string;
    }
  | { ok: false; code: JevFailureCode; reason: string };

export interface JevCredential {
  apiKey: string;
  source: "project" | "environment";
  integrationId: string | null;
}

export interface JevConfig {
  endpoint: string;
  model: string;
  timeoutMs: number;
}

/**
 * Injectable transport and overrides. Production passes nothing: the endpoint
 * and model then come from the documented defaults (or their env overrides).
 */
export interface JevDeps {
  fetchImpl?: typeof fetch;
  env?: NodeJS.ProcessEnv;
  endpoint?: string;
  model?: string;
  timeoutMs?: number;
}

export interface JevChoiceInput {
  credential: JevCredential | null;
  adapter: string;
  harnessName?: string;
  title?: string;
  objective?: string;
  prompt?: string;
  risk?: string;
  models: HarnessModel[];
  /** The catalog came from a failed refresh, so its list may be stale. */
  stale?: boolean;
}

function recordOf(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function parseJson(value: unknown): unknown {
  if (typeof value !== "string") return value;
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

function clean(value: unknown, max = MAX_TEXT_CHARS): string {
  if (typeof value !== "string") return "";
  return value.trim().slice(0, max);
}

function positiveNumber(value: unknown): number | null {
  const number = typeof value === "number" ? value : Number(value);
  return Number.isFinite(number) && number > 0 ? number : null;
}

function clampTimeout(value: number | null | undefined): number {
  if (!value) return DEFAULT_JEV_TIMEOUT_MS;
  return Math.max(MIN_TIMEOUT_MS, Math.min(MAX_TIMEOUT_MS, Math.round(value)));
}

/** The endpoint/model/timeout actually in force, without any credential. */
export function resolveJevConfig(deps: JevDeps = {}): JevConfig {
  const env = deps.env ?? process.env;
  const endpoint = (deps.endpoint ?? env.JEV_API_URL ?? DEFAULT_JEV_ENDPOINT).trim();
  const model = (deps.model ?? env.JEV_MODEL ?? DEFAULT_JEV_MODEL).trim();
  const fromEnv = positiveNumber(env.JEV_TIMEOUT_MS);
  const timeoutMs = clampTimeout(deps.timeoutMs ?? fromEnv ?? DEFAULT_JEV_TIMEOUT_MS);
  return {
    endpoint: /^https?:\/\//i.test(endpoint) ? endpoint : DEFAULT_JEV_ENDPOINT,
    model: model || DEFAULT_JEV_MODEL,
    timeoutMs,
  };
}

function keyFromConfig(value: unknown): string {
  const config = recordOf(parseJson(value));
  return clean(config?.apiKey ?? config?.api_key, 512);
}

function keyFromEnv(env: NodeJS.ProcessEnv): string {
  return clean(env.JEV_API_KEY, 512);
}

/**
 * The project key wins over the install-wide env fallback, matching the
 * existing tracker-credential pattern. Neither is ever returned to a client.
 */
export async function loadJevCredential(
  db: Db,
  projectId: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<JevCredential | null> {
  if (projectId) {
    let row: { id?: unknown; config?: unknown } | undefined;
    try {
      const rows = await db.rows<{ id?: unknown; config?: unknown }>(
        `select id, config from project_integrations
          where project_id = $1 and provider = 'jev' and enabled = true
          order by created_at asc limit 1`,
        [projectId],
      );
      row = rows[0];
    } catch {
      // A credential read must not be the reason a task cannot start. The
      // caller still gets an explicit unconfigured/fallback record.
      row = undefined;
    }
    const apiKey = keyFromConfig(row?.config);
    if (apiKey) {
      return {
        apiKey,
        source: "project",
        integrationId: typeof row?.id === "string" ? row.id : null,
      };
    }
  }
  const apiKey = keyFromEnv(env);
  return apiKey ? { apiKey, source: "environment", integrationId: null } : null;
}

export interface ProjectRoutingDeps extends JevDeps {}

/** The UI-facing routing state. The credential never leaves the server. */
export async function projectRoutingView(
  db: Db,
  projectId: string,
  configuration: unknown,
  deps: ProjectRoutingDeps = {},
): Promise<ProjectRoutingView> {
  const config = resolveJevConfig(deps);
  const credential = await loadJevCredential(db, projectId, deps.env ?? process.env);
  return {
    autoRouteModels: projectHarnessPolicy(configuration).autoRouteModels,
    jev: {
      configured: Boolean(credential),
      source: credential?.source ?? null,
      model: config.model,
      endpoint: config.endpoint,
      timeoutMs: config.timeoutMs,
    },
  };
}

/**
 * Store or revoke this project's Jev key in the existing project credential
 * store (`project_integrations`). The key is write-only from the UI's point of
 * view: readers receive `configured`/`source`, never the value.
 */
export async function saveJevApiKey(
  db: Db,
  projectId: string,
  apiKey: string | null | undefined,
): Promise<{ ok: true } | { ok: false; error: string }> {
  try {
    const project = (await db.rows(`select id from projects where id = $1`, [projectId]))[0];
    if (!project) return { ok: false, error: "Unknown project" };

    const key = clean(apiKey, 512);
    if (!key) {
      await db.rows(`delete from project_integrations where project_id = $1 and provider = 'jev'`, [
        projectId,
      ]);
      return { ok: true };
    }

    await db.rows(
      `insert into project_integrations (id, project_id, provider, name, enabled, config)
       values ($1,$2,'jev','Jev',true,$3::jsonb)
       on conflict (project_id, provider, name)
       do update set enabled = true, config = excluded.config, updated_at = now()`,
      [newId("int"), projectId, JSON.stringify({ apiKey: key })],
    );
    return { ok: true };
  } catch {
    // Never echo the key or the database detail. The caller can retry.
    return { ok: false, error: "Could not save the Jev API key." };
  }
}

function failure(code: JevFailureCode, reason: string): JevChoice {
  return { ok: false, code, reason };
}

function endpointFailure(status: number): JevChoice {
  if (status === 401 || status === 403) {
    return failure("invalid_key", "Jev rejected the saved API key; using the harness default.");
  }
  if (status === 429 || status === 529) {
    return failure("rate_limited", `Jev is rate limiting this install (HTTP ${status}); using the harness default.`);
  }
  return failure("http_error", `Jev returned HTTP ${status}; using the harness default.`);
}

function confidenceOf(value: unknown): number | null {
  if (typeof value !== "number" || !Number.isFinite(value)) return null;
  return Math.max(0, Math.min(1, value));
}

function candidateText(model: HarnessModel): string {
  const label = clean(model.label || model.id, 160);
  const description = clean(model.description, MAX_TEXT_CHARS);
  return description ? `${label} — ${description}` : label;
}

function kindLabel(kind: string): string {
  return kind === "other" ? "general" : kind;
}

/**
 * Ask Jev to pick one model from the harness's live catalog.
 *
 * Every failure mode returns a readable, credential-free reason so the caller
 * can record a visible fallback instead of throwing or silently defaulting.
 */
export async function chooseModelWithJev(
  input: JevChoiceInput,
  deps: JevDeps = {},
): Promise<JevChoice> {
  const config = resolveJevConfig(deps);
  if (!input.credential?.apiKey) {
    return failure("unconfigured", "Jev is not configured for this project; using the harness default.");
  }
  if (input.models.length === 0) {
    return failure(
      "no_models",
      `Jev cannot choose a model because ${input.adapter} has no live model list; using the harness default.`,
    );
  }

  // Keep the harness's reported default in the candidate set even when the
  // catalog is longer than Jev's request budget.
  const defaultModel = input.models.find((model) => model.default);
  const ordered = defaultModel
    ? [defaultModel, ...input.models.filter((model) => model.id !== defaultModel.id)]
    : input.models;
  const seen = new Set<string>();
  const candidates: HarnessModel[] = [];
  for (const model of ordered) {
    const id = clean(model.id, 240);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    candidates.push({ ...model, id, label: clean(model.label || id, 160) });
    if (candidates.length >= MAX_CANDIDATES) break;
  }
  if (candidates.length === 0) {
    return failure(
      "no_models",
      `Jev cannot choose a model because ${input.adapter} has no usable model ids; using the harness default.`,
    );
  }

  const criteria: Record<string, string> = {};
  for (const model of candidates) criteria[model.id] = candidateText(model);

  const state: Record<string, unknown> = {
    prompt: clean(input.prompt, MAX_PROMPT_CHARS) || clean(input.objective, MAX_PROMPT_CHARS) || clean(input.title, MAX_PROMPT_CHARS),
    task: {
      title: clean(input.title, MAX_TEXT_CHARS),
      objective: clean(input.objective, MAX_PROMPT_CHARS),
      risk: clean(input.risk, 40),
    },
    harness: {
      adapter: clean(input.adapter, 80),
      name: clean(input.harnessName || input.adapter, 120),
    },
    candidates: candidates.map((model) => ({
      id: model.id,
      label: model.label,
      ...(model.description ? { description: clean(model.description, MAX_TEXT_CHARS) } : {}),
    })),
  };

  const payload = {
    model: config.model,
    state,
    questions: {
      model: {
        type: "choice",
        instructions:
          "Choose the one model best suited to complete this task on the active harness. " +
          "The candidate keys are the only models the harness currently reports; pick exactly one key. " +
          "Optimize for quality first, then context capacity and cost. Do not invent a model.",
        criteria,
      },
      task_kind: {
        type: "choice",
        instructions:
          "Classify the task so the routing record can explain the model choice. Pick exactly one kind.",
        criteria: TASK_KINDS,
      },
    },
  };

  const fetchImpl = deps.fetchImpl ?? globalThis.fetch;
  if (typeof fetchImpl !== "function") {
    return failure("unreachable", "Jev could not be reached; using the harness default.");
  }

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), config.timeoutMs);
  let response: Response;
  let text: string;
  try {
    response = await fetchImpl(config.endpoint, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${input.credential.apiKey}`,
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify(payload),
      signal: controller.signal,
    });
    text = await response.text();
  } catch {
    return controller.signal.aborted
      ? failure("timeout", `Jev did not answer within ${config.timeoutMs}ms; using the harness default.`)
      : failure("unreachable", "Jev could not be reached; using the harness default.");
  } finally {
    clearTimeout(timer);
  }

  if (!response.ok) return endpointFailure(response.status);

  let body: unknown = null;
  try {
    body = text ? JSON.parse(text) : null;
  } catch {
    body = null;
  }
  const root = recordOf(body);
  if (!root) {
    return failure("invalid_response", "Jev returned an unreadable decision; using the harness default.");
  }
  const code = root.code;
  if (typeof code === "number" && code !== 0) {
    return failure("invalid_response", "Jev returned an invalid decision; using the harness default.");
  }
  const result = recordOf(recordOf(root.data)?.result);
  const answers = recordOf(result?.answers);
  const answer = recordOf(answers?.model);
  const choice = clean(answer?.choice, 240);
  if (!answer || answer.type !== "choice" || !choice) {
    return failure("invalid_response", "Jev returned an invalid decision; using the harness default.");
  }

  const match =
    candidates.find((model) => model.id === choice) ??
    candidates.find((model) => model.id.toLowerCase() === choice.toLowerCase()) ??
    candidates.find((model) => model.label.toLowerCase() === choice.toLowerCase());
  if (!match) {
    return failure(
      "unsupported",
      `Jev chose a model ${input.adapter} does not currently report; using the harness default.`,
    );
  }

  const rawKind = clean(recordOf(answers?.task_kind)?.choice, 60);
  const kind = rawKind in TASK_KINDS ? rawKind : "other";
  const confidence = confidenceOf(answer?.confidence);
  const percent = confidence === null ? "" : ` (confidence ${Math.round(confidence * 100)}%)`;
  const stale = input.stale ? " from a live list that may be stale" : "";
  const label = match.label || match.id;
  const displayed = label === match.id ? match.id : `${label} (${match.id})`;
  return {
    ok: true,
    model: match.id,
    label,
    kind,
    confidence,
    reason: `Jev chose ${displayed} for a ${kindLabel(kind)} task${percent}${stale}.`,
  };
}
