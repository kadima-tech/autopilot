import {
  projectHarnessPolicy,
  type AppSettings,
  type HarnessModel,
  type JevKeySource,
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
export const JEV_MAX_CANDIDATES = 60;
export const JEV_MAX_REQUEST_BYTES = 32 * 1024;
const MAX_CANDIDATES = JEV_MAX_CANDIDATES;
const MAX_PROMPT_CHARS = 6_000;
const MAX_TEXT_CHARS = 400;
/** Below this confidence a voice decision is not acted on; the agent answers instead. */
export const DEFAULT_JEV_VOICE_MIN_CONFIDENCE = 0.6;
/** The option a voice decision takes when the command needs reasoning or none of the others fits. */
export const JEV_VOICE_ESCALATE = "escalate";
const INSTALL_KEY = "jev:apiKey";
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
  source: JevKeySource;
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

/** Never echoes the key or the database detail; the caller can retry. */
const SAVE_FAILED = "Could not save the Jev API key.";

function keyFromConfig(value: unknown): string {
  const config = recordOf(parseJson(value));
  return clean(config?.apiKey ?? config?.api_key, 512);
}

function keyFromEnv(env: NodeJS.ProcessEnv): string {
  return clean(env.JEV_API_KEY, 512);
}

/** The key saved for the whole install (Settings), if any. A failed read is "none", never an error. */
async function installKey(db: Db): Promise<string> {
  try {
    const row = (await db.rows<{ value?: unknown }>(`select value from app_settings where key = $1`, [INSTALL_KEY]))[0];
    return keyFromConfig(row?.value);
  } catch {
    return "";
  }
}

/**
 * The project's key wins, then the one saved for the whole install, then the
 * `JEV_API_KEY` environment variable. An empty `projectId` is a caller that
 * spans projects (voice). None is ever returned to a client.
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
  const saved = await installKey(db);
  if (saved) return { apiKey: saved, source: "install", integrationId: null };
  const apiKey = keyFromEnv(env);
  return apiKey ? { apiKey, source: "environment", integrationId: null } : null;
}

/** `AppSettings.jev`: whether a key is available to callers that span projects. Never the key. */
export async function installJevView(db: Db, env: NodeJS.ProcessEnv = process.env): Promise<NonNullable<AppSettings["jev"]>> {
  const credential = await loadJevCredential(db, "", env);
  return { configured: Boolean(credential), source: credential && credential.source !== "project" ? credential.source : null };
}

/** Store or revoke the install-wide Jev key. Write-only, like the project's: readers get `configured` and `source`. */
export async function saveInstallJevApiKey(db: Db, apiKey: string | null | undefined): Promise<{ ok: true } | { ok: false; error: string }> {
  try {
    const key = clean(apiKey, 512);
    if (!key) {
      await db.rows(`delete from app_settings where key = $1`, [INSTALL_KEY]);
      return { ok: true };
    }
    await db.rows(
      `insert into app_settings (key, value, updated_at) values ($1,$2::jsonb,now())
       on conflict (key) do update set value = excluded.value, updated_at = now()`,
      [INSTALL_KEY, JSON.stringify({ apiKey: key })],
    );
    return { ok: true };
  } catch {
    return { ok: false, error: SAVE_FAILED };
  }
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
    return { ok: false, error: SAVE_FAILED };
  }
}

/** A request that produced no usable answers: the code, and a sentence that never contains the key. */
export interface JevFailure {
  ok: false;
  code: JevFailureCode;
  reason: string;
}

const failed = (code: JevFailureCode, reason: string): JevFailure => ({ ok: false, code, reason });

function endpointFailure(status: number): JevFailure {
  if (status === 401 || status === 403) return failed("invalid_key", "Jev rejected the saved API key");
  if (status === 429 || status === 529) return failed("rate_limited", `Jev is rate limiting this install (HTTP ${status})`);
  return failed("http_error", `Jev returned HTTP ${status}`);
}

export interface JevQuestion {
  type: "choice";
  instructions: string;
  /** Option key to what it means; Jev answers with one key. */
  criteria: Record<string, string>;
}

const INVALID_DECISION = failed("invalid_response", "Jev returned an invalid decision");

/**
 * One request to Jev: the transport, the time budget and the reading of the
 * envelope, shared by every decision. Returns the answers by question id.
 */
async function askJev(
  apiKey: string,
  state: Record<string, unknown>,
  questions: Record<string, JevQuestion>,
  deps: JevDeps,
): Promise<{ ok: true; answers: Record<string, unknown> } | JevFailure> {
  const config = resolveJevConfig(deps);
  const unreachable = failed("unreachable", "Jev could not be reached");
  const fetchImpl = deps.fetchImpl ?? globalThis.fetch;
  if (typeof fetchImpl !== "function") return unreachable;

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), config.timeoutMs);
  let response: Response;
  let text: string;
  try {
    response = await fetchImpl(config.endpoint, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${apiKey}`,
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify({ model: config.model, state, questions }),
      signal: controller.signal,
    });
    text = await response.text();
  } catch {
    return controller.signal.aborted ? failed("timeout", `Jev did not answer within ${config.timeoutMs}ms`) : unreachable;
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
  if (!root) return failed("invalid_response", "Jev returned an unreadable decision");
  if (typeof root.code === "number" && root.code !== 0) return INVALID_DECISION;
  const answers = recordOf(recordOf(recordOf(root.data)?.result)?.answers);
  return answers ? { ok: true, answers } : INVALID_DECISION;
}

/** One question's answer: the key chosen and how sure Jev is; null when it is not a usable choice. */
function choiceOf(answers: Record<string, unknown>, question: string, max = 240): { choice: string; confidence: number | null } | null {
  const answer = recordOf(answers[question]);
  const choice = clean(answer?.choice, max);
  if (!answer || answer.type !== "choice" || !choice) return null;
  return { choice, confidence: confidenceOf(answer.confidence) };
}

const HARNESS_DEFAULT = "; using the harness default.";

function failure(code: JevFailureCode, reason: string): JevChoice {
  return { ok: false, code, reason };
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

  const asked = await askJev(input.credential.apiKey, state, {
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
  }, deps);
  if (!asked.ok) return failure(asked.code, `${asked.reason}${HARNESS_DEFAULT}`);
  const { answers } = asked;
  const answer = choiceOf(answers, "model");
  if (!answer) return failure(INVALID_DECISION.code, `${INVALID_DECISION.reason}${HARNESS_DEFAULT}`);
  const { choice } = answer;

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

  const rawKind = choiceOf(answers, "task_kind", 60)?.choice ?? "";
  const kind = rawKind in TASK_KINDS ? rawKind : "other";
  const { confidence } = answer;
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

export interface JevVoiceOption {
  /** What Jev answers with; it carries the ids the action needs. */
  key: string;
  /** One short human sentence: titles, identifiers and project names. */
  description: string;
}

export interface JevVoiceIntentInput {
  credential: JevCredential | null;
  /** What the user said. */
  query: string;
  /** What the app is showing, the trimmed portfolio and whatever else helps the choice. */
  state: Record<string, unknown>;
  /** Most relevant first; the tail is dropped when the request would be too large. */
  options: JevVoiceOption[];
}

export type JevVoiceIntent =
  | { ok: true; choice: string; confidence: number | null; offered: number; trimmed: boolean }
  | (JevFailure & { offered?: number; trimmed?: boolean });

/** The confidence a voice decision needs, from `JEV_VOICE_MIN_CONFIDENCE` when that is a number from 0 to 1. */
export function resolveJevVoiceMinConfidence(env: NodeJS.ProcessEnv = process.env): number {
  const value = Number(env.JEV_VOICE_MIN_CONFIDENCE);
  return env.JEV_VOICE_MIN_CONFIDENCE?.trim() && Number.isFinite(value) && value >= 0 && value <= 1 ? value : DEFAULT_JEV_VOICE_MIN_CONFIDENCE;
}

const VOICE_INSTRUCTIONS =
  "The user spoke a command to an app that runs software projects. Choose the one option that does exactly what they asked. " +
  `Choose "${JEV_VOICE_ESCALATE}" when the command needs reasoning, a longer answer, several steps, or when no option clearly fits. Never guess between similar options.`;

/** The request for a voice decision, cut to Jev's limits: at most 60 options and 32 KiB, dropping from the tail. */
export function jevVoiceRequest(input: Pick<JevVoiceIntentInput, "query" | "state" | "options">): {
  state: Record<string, unknown>;
  questions: Record<string, JevQuestion>;
  offered: string[];
  trimmed: boolean;
} {
  const escalate: JevVoiceOption = { key: JEV_VOICE_ESCALATE, description: "Needs reasoning, a longer answer, or none of these fits." };
  const seen = new Set<string>([JEV_VOICE_ESCALATE]);
  const unique = input.options.filter((option) => option.key && !seen.has(option.key) && seen.add(option.key));
  let kept = unique.slice(0, MAX_CANDIDATES - 1);
  const state = { ...input.state, query: clean(input.query, MAX_PROMPT_CHARS) };
  const build = () => ({
    intent: {
      type: "choice" as const,
      instructions: VOICE_INSTRUCTIONS,
      criteria: Object.fromEntries([...kept, escalate].map((option) => [option.key, clean(option.description, MAX_TEXT_CHARS)])),
    },
  });
  const size = () => Buffer.byteLength(JSON.stringify({ model: DEFAULT_JEV_MODEL, state, questions: build() }), "utf8");
  // The model name in the real request may be longer than the default's; the margin covers it.
  while (kept.length && size() > JEV_MAX_REQUEST_BYTES - 256) kept = kept.slice(0, -1);
  return { state, questions: build(), offered: [...kept.map((option) => option.key), JEV_VOICE_ESCALATE], trimmed: kept.length < unique.length };
}

/**
 * Ask Jev which one of the offered actions a spoken command means. It returns
 * a key that was offered or a failure; whether the confidence is enough to act
 * on is the caller's decision.
 */
export async function chooseVoiceIntentWithJev(input: JevVoiceIntentInput, deps: JevDeps = {}): Promise<JevVoiceIntent> {
  if (!input.credential?.apiKey) return failed("unconfigured", "Jev is not configured for this install");
  const request = jevVoiceRequest(input);
  const sent = { offered: request.offered.length, trimmed: request.trimmed };
  const asked = await askJev(input.credential.apiKey, request.state, request.questions, deps);
  if (!asked.ok) return { ...asked, ...sent };
  const answer = choiceOf(asked.answers, "intent", 600);
  if (!answer) return { ...INVALID_DECISION, ...sent };
  if (!request.offered.includes(answer.choice)) return { ...failed("unsupported", "Jev chose an action that was not offered"), ...sent };
  return { ok: true, ...answer, ...sent };
}
