import path from "node:path";
import type { DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessUsage, HarnessUsageWindow } from "@autopilot/contracts";
import { runCodex } from "./adapter";
import { readCodexAuth, type CodexAuth } from "./codex-credentials";
import { harnessBinary } from "../../workers/runtime-agent/src/harnesses";
import { num, recordOf, text } from "../../workers/runtime-agent/src/util/json";
import { homeDir } from "../../workers/runtime-agent/src/util/paths";
import { allowanceOf, arrayOf, bool, emptyUsage, fetchUsageJson, iso, percent, usageError, windowLabel } from "../../workers/runtime-agent/src/harness-modules/usage-kit";
import { emptyHarnessModelCatalog, parseJsonOutput, parseProviderModels, sanitizeDetail, type ModelProbeDeps } from "../../workers/runtime-agent/src/harness-modules/model-kit";
import { harnessConfigEnv } from "../../workers/runtime-agent/src/harness-modules/config-env";
import type { UsageCredential, WorkerHarnessModule } from "../../workers/runtime-agent/src/harness-modules/types";

/** Codex CLI: its ChatGPT account, plan usage and model list. */

const CODEX_USAGE_URL = "https://chatgpt.com/backend-api/wham/usage";

export function codexWindow(key: string, value: unknown, fallbackLabel?: string): HarnessUsageWindow | null {
  const row = recordOf(value);
  if (!row) return null;
  const seconds = num(row.limit_window_seconds ?? row.window_seconds ?? row.windowSeconds);
  const used = percent(row.used_percent ?? row.usedPercent ?? row.utilization);
  if (used === null && seconds === null) return null;
  const resetAfter = num(row.reset_after_seconds);
  return {
    key,
    label: seconds !== null ? windowLabel(seconds) : (fallbackLabel ?? "Usage window"),
    usedPercent: used,
    resetsAt:
      iso(row.reset_at ?? row.resets_at) ??
      (resetAfter !== null ? new Date(Date.now() + resetAfter * 1000).toISOString() : null),
    windowSeconds: seconds,
    remaining: null,
    limit: null,
    unit: null,
  };
}

export function chatGptPlan(plan: string | null): string | null {
  const value = (plan ?? "").toLowerCase();
  if (!value) return null;
  if (value === "plus") return "ChatGPT Plus";
  if (value === "pro") return "ChatGPT Pro";
  if (value === "team" || value === "business") return "ChatGPT Team";
  if (value === "enterprise") return "ChatGPT Enterprise";
  if (value === "free") return "ChatGPT Free";
  if (value === "go") return "ChatGPT Go";
  if (value === "api") return "OpenAI API";
  return `ChatGPT ${value.charAt(0).toUpperCase()}${value.slice(1)}`;
}

export function parseCodexUsage(payload: unknown, fallbackPlan: string | null = null): HarnessUsage {
  const root = recordOf(payload);
  if (!root) {
    return emptyUsage("Codex's usage endpoint returned an empty response.", "error");
  }

  const plan = text(root.plan_type) ?? fallbackPlan;
  const windows: HarnessUsageWindow[] = [];
  const rate = recordOf(root.rate_limit);
  if (rate) {
    const primary = codexWindow("primary", rate.primary_window);
    if (primary) windows.push(primary);
    const secondary = codexWindow("secondary", rate.secondary_window, "Weekly");
    if (secondary) windows.push(secondary);
  }

  for (const entry of arrayOf(root.additional_rate_limits)) {
    const row = recordOf(entry);
    const limit = recordOf(row?.rate_limit);
    if (!row || !limit) continue;
    const name = text(row.limit_name) ?? text(row.metered_feature) ?? "Additional";
    const window = codexWindow(`additional-${name}`, limit.primary_window, name);
    if (window) windows.push(window);
  }

  let detail: string | null = null;
  const credits = recordOf(root.credits);
  if (credits) {
    if (bool(credits.unlimited)) {
      windows.push({
        key: "credits",
        label: "Credits",
        usedPercent: null,
        resetsAt: null,
        windowSeconds: null,
        remaining: null,
        limit: null,
        unit: "credits",
        unlimited: true,
      });
    } else if (bool(credits.has_credits)) {
      const balance = num(credits.balance);
      if (balance !== null) {
        windows.push({
          key: "credits",
          label: "Credit balance",
          usedPercent: null,
          resetsAt: null,
          windowSeconds: null,
          remaining: balance,
          limit: null,
          unit: "credits",
        });
      }
    } else if (credits.has_credits === false) {
      detail = "No credits remaining.";
    }
  }

  return {
    status: "ok",
    allowance: allowanceOf(windows),
    subscription: plan,
    plan: chatGptPlan(plan),
    windows,
    stale: false,
    detail: windows.length === 0 ? (detail ?? "The provider returned no usage windows.") : detail,
    fetchedAt: new Date().toISOString(),
  };
}

/** An API key has no allowance: requests are billed per token. */
function codexApiKeyUsage(): HarnessUsage {
  return {
    ...emptyUsage(
      "Codex is signed in with an API key; requests are billed per token and have no subscription allowance.",
    ),
    subscription: "api",
    plan: "OpenAI API",
  };
}

/** The ChatGPT plan's windows for one access token. */
async function fetchCodexUsage(accessToken: string, accountId: string | null, fallbackPlan: string | null = null): Promise<HarnessUsage> {
  const headers: Record<string, string> = {
    Authorization: `Bearer ${accessToken}`,
    Accept: "application/json",
  };
  if (accountId) headers["ChatGPT-Account-Id"] = accountId;

  const result = await fetchUsageJson(CODEX_USAGE_URL, headers);
  if (result.error) {
    return { ...emptyUsage(usageError("Codex", result), "error"), fetchedAt: new Date().toISOString() };
  }
  return parseCodexUsage(result.body, fallbackPlan);
}

export async function probeCodexUsage(instance: HarnessInstance): Promise<HarnessUsage> {
  const dir = instance.configPath ?? path.join(homeDir(), ".codex");
  const auth = await readCodexAuth(dir);
  if (!auth.accessToken) {
    if (auth.apiKey) return codexApiKeyUsage();
    return emptyUsage("No Codex sign-in found — run `codex login` to enable usage.");
  }
  return fetchCodexUsage(auth.accessToken, auth.accountId);
}

/** A configured account: a ChatGPT sign-in the broker holds, or an OpenAI API key. */
export async function probeCodexCredentialUsage(credential: UsageCredential): Promise<HarnessUsage | null> {
  if (credential.kind === "broker") return fetchCodexUsage(credential.value, credential.accountId, credential.plan);
  if (credential.kind === "openai_api_key") return codexApiKeyUsage();
  return null;
}

export function codexCredentials(configPath: string | null, deps: ModelProbeDeps): Promise<CodexAuth> {
  const dir = configPath || path.join(process.env.HOME ?? "", ".codex");
  const read = (deps.readCodexAuth as typeof readCodexAuth | undefined) ?? readCodexAuth;
  return read(dir, { readJson: deps.readJson, envApiKeyFallback: true });
}

export async function probeCodexModels(
  harness: DetectedHarness,
  configPath: string | null,
  deps: ModelProbeDeps,
): Promise<HarnessModelCatalog> {
  // `codex debug models` is the CLI's own catalog command: it reads the same
  // CODEX_HOME sign-in a run uses, refreshes that login when needed, and emits
  // the provider's model catalog as JSON.
  const binary = harnessBinary("codex", harness.path || "codex");
  const cli = await deps.run(binary, ["debug", "models"], harnessConfigEnv("codex", configPath));
  if (cli.code === 0) {
    const models = parseProviderModels(parseJsonOutput(cli.stdout));
    if (models.length > 0) {
      return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
    }
  }

  const credentials = await codexCredentials(configPath, deps);
  if (!credentials.accessToken && !credentials.apiKey) {
    return emptyHarnessModelCatalog(
      "Codex is not signed in, so its model list cannot be read. Sign in with `codex login`, then retry.",
    );
  }

  if (credentials.accessToken) {
    const headers: Record<string, string> = {
      Authorization: `Bearer ${credentials.accessToken}`,
      Accept: "application/json",
    };
    if (credentials.accountId) headers["ChatGPT-Account-Id"] = credentials.accountId;
    const version = encodeURIComponent(harness.version ?? "0.0.0");
    const response = await deps.fetchJson(
      `https://chatgpt.com/backend-api/codex/models?client_version=${version}`,
      headers,
    );
    const models = parseProviderModels(response.body);
    if (!response.error && models.length > 0) {
      return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
    }
  }

  if (credentials.apiKey) {
    const response = await deps.fetchJson("https://api.openai.com/v1/models", {
      Authorization: `Bearer ${credentials.apiKey}`,
      Accept: "application/json",
    });
    const models = parseProviderModels(response.body);
    if (!response.error && models.length > 0) {
      return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
    }
  }

  const cliDetail =
    cli.code === 0
      ? "Codex returned no models."
      : sanitizeDetail(
          cli.stderr || cli.stdout,
          `Codex's model command failed (exit ${cli.code}).`,
        );
  return {
    status: "error",
    models: [],
    stale: false,
    checkedAt: null,
    detail: `${cliDetail} Retry, or run \`codex login\` if the sign-in expired.`,
  };
}

export const codexModule: WorkerHarnessModule = {
  id: "codex",
  adapter: runCodex,
  account: async (dir) => (await readCodexAuth(dir)).account,
  usage: probeCodexUsage,
  credentialUsage: probeCodexCredentialUsage,
  models: probeCodexModels,
};
