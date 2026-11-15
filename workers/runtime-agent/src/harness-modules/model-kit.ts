import { execFile } from "node:child_process";
import {
  emptyHarnessModelCatalog,
  type DetectedHarness,
  type HarnessModel,
  type HarnessModelCatalog,
} from "@autopilot/contracts";
import type { readClaudeOAuth } from "../claude-credentials";
import type { readCodexAuth } from "../codex-credentials";
import { harnessBinary } from "../harnesses";
import type { FetchJsonResult } from "../util/http";

/**
 * Shared pieces for a harness's model probe: running the CLI, parsing lists,
 * redacting errors. `cliModelCatalog` is the whole probe for a CLI that has a
 * `models` command; harnesses that need more provide their own.
 */

export const PROBE_TIMEOUT_MS = 8000;
const MAX_OUTPUT_BYTES = 256 * 1024;
const MAX_MODELS = 300;

const ANSI = /\u001b\[[0-9;]*m/g;

export interface CommandResult {
  code: number;
  stdout: string;
  stderr: string;
}

export type JsonResult = Pick<FetchJsonResult, "status" | "body" | "error">;

export interface ModelProbeDeps {
  run: (binary: string, args: string[], env: NodeJS.ProcessEnv) => Promise<CommandResult>;
  fetchJson: (url: string, headers: Record<string, string>) => Promise<JsonResult>;
  readJson: (file: string) => Promise<unknown>;
  readClaudeOAuth: typeof readClaudeOAuth;
  readCodexAuth: typeof readCodexAuth;
}

export function runCommand(binary: string, args: string[], env: NodeJS.ProcessEnv): Promise<CommandResult> {
  return new Promise((resolve) => {
    execFile(
      binary,
      args,
      {
        timeout: PROBE_TIMEOUT_MS,
        killSignal: "SIGKILL",
        maxBuffer: MAX_OUTPUT_BYTES,
        env: { ...env, NO_COLOR: "1", CI: "1" },
      },
      (err, stdout, stderr) => {
        const code = err ? Number((err as NodeJS.ErrnoException & { code?: number }).code ?? 1) : 0;
        resolve({
          code: Number.isNaN(code) ? 1 : code,
          stdout: String(stdout ?? ""),
          stderr: String(stderr ?? ""),
        });
      },
    );
  });
}

export function cleanLines(text: string): string[] {
  return text
    .replace(ANSI, "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

export function modelId(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const id = value.trim().replace(/^["']|["']$/g, "");
  if (!id || id.length > 240) return null;
  if (/^(available models|default model|models|name|id)[:.]?$/i.test(id)) return null;
  return id;
}

export function dedupe(models: HarnessModel[]): HarnessModel[] {
  const seen = new Set<string>();
  const result: HarnessModel[] = [];
  for (const model of models) {
    if (seen.has(model.id)) continue;
    seen.add(model.id);
    result.push(model);
    if (result.length >= MAX_MODELS) break;
  }
  return result;
}

export function fromId(id: string, label?: string, extra: Partial<HarnessModel> = {}): HarnessModel {
  return { id, label: label?.trim() || id, ...extra };
}

export function stripBullet(line: string): string {
  return line.replace(/^([*•]|[-–—])\s+/, "").trim();
}

/** Provider model endpoints differ only in wrapper key; normalise all of them. */
export function parseProviderModels(payload: unknown): HarnessModel[] {
  if (!payload || typeof payload !== "object") return [];
  const root = payload as Record<string, unknown>;
  // `additional_model_options` is what Claude Code's bootstrap endpoint
  // returns; the rest are the provider APIs and Codex's `debug models`.
  const rows = [
    root.data,
    root.models,
    root.items,
    root.results,
    root.additional_model_options,
  ].find(Array.isArray);
  if (!Array.isArray(rows)) return [];
  const models: HarnessModel[] = [];
  for (const row of rows) {
    if (typeof row === "string") {
      const id = modelId(row);
      if (id) models.push(fromId(id));
      continue;
    }
    if (!row || typeof row !== "object" || Array.isArray(row)) continue;
    const entry = row as Record<string, unknown>;
    // A disabled Claude model option is intentionally not usable, and a model
    // hidden from Codex's own picker is not a choice the user should see.
    if (
      entry.disabled === true ||
      (typeof entry.disabled_reason === "string" && entry.disabled_reason.trim() !== "") ||
      (typeof entry.visibility === "string" && entry.visibility.toLowerCase() === "hide")
    ) {
      continue;
    }
    const id = modelId(entry.id ?? entry.model ?? entry.value ?? entry.slug ?? entry.name);
    if (!id) continue;
    const label = modelId(entry.display_name ?? entry.displayName ?? entry.label ?? entry.name);
    const description = modelId(entry.description ?? entry.summary);
    models.push(
      fromId(id, label ?? id, {
        ...(description ? { description } : {}),
        ...(entry.is_default === true ? { default: true } : {}),
      }),
    );
  }
  return dedupe(models);
}

export function sanitizeDetail(text: string, fallback: string): string {
  const first = text
    .replace(ANSI, "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean);
  if (!first) return fallback;
  const redacted = first
    // JWT-shaped and long bearer-like values.
    .replace(/\b[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{8,}\b/g, "[redacted]")
    .replace(/\b(sk|pk|api|key|token|secret)[-_][A-Za-z0-9_-]{8,}\b/gi, "[redacted]")
    .replace(/((?:api[_-]?key|access[_-]?token|refresh[_-]?token|authorization|bearer|secret)\s*[:=]\s*)\S+/gi, "$1[redacted]");
  const safe = redacted.length > 240 ? `${redacted.slice(0, 237)}…` : redacted;
  // Provider errors often contain a URL or a credential hint; keep the message
  // readable but never let an opaque value through.
  return safe || fallback;
}

export function parseJsonOutput(text: string): unknown {
  const trimmed = text.trim();
  if (!trimmed) return null;
  try {
    return JSON.parse(trimmed) as unknown;
  } catch {
    // Harnesses sometimes print a diagnostic before the JSON payload.
    const start = trimmed.indexOf("{");
    const end = trimmed.lastIndexOf("}");
    if (start < 0 || end <= start) return null;
    try {
      return JSON.parse(trimmed.slice(start, end + 1)) as unknown;
    } catch {
      return null;
    }
  }
}

/** A catalog from the CLI's own model command, parsed by `parse`. */
export async function cliModelCatalog(
  harness: DetectedHarness,
  args: string[],
  parse: (text: string) => HarnessModel[],
  env: NodeJS.ProcessEnv,
  deps: ModelProbeDeps,
): Promise<HarnessModelCatalog> {
  const binary = harnessBinary(harness.id, harness.path || harness.id);
  const result = await deps.run(binary, args, env);
  const models = result.code === 0 ? parse(result.stdout) : [];
  if (models.length > 0) {
    return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
  }
  const detail = sanitizeDetail(
    result.stderr || result.stdout,
    result.code === 0
      ? `${harness.name} returned no models.`
      : `${harness.name} could not list models (exit ${result.code}).`,
  );
  return {
    status: "error",
    models: [],
    stale: false,
    checkedAt: null,
    detail: `${harness.name}'s model command failed: ${detail}`,
  };
}

export { emptyHarnessModelCatalog };
