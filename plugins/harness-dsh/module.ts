import type { HarnessInstance, HarnessModelCatalog, HarnessUsage, HarnessUsageWindow } from "@autopilot/contracts";
import { runDsh } from "./adapter";
import { num, recordOf, text } from "../../workers/runtime-agent/src/util/json";
import { arrayOf, bool, emptyUsage, fetchUsageJson, usageError } from "../../workers/runtime-agent/src/harness-modules/usage-kit";
import { emptyHarnessModelCatalog, parseProviderModels, type ModelProbeDeps } from "../../workers/runtime-agent/src/harness-modules/model-kit";
import type { UsageCredential, WorkerHarnessModule } from "../../workers/runtime-agent/src/harness-modules/types";

/** DeepSeek Harness: the API key's balance and model list. */

const DEEPSEEK_BALANCE_URL = "https://api.deepseek.com/user/balance";
/** The instance id suffix for the API-key identity this module adds. */
const API_INSTANCE = ":dsh-api";

export function parseDeepSeekBalance(payload: unknown): HarnessUsage {
  const root = recordOf(payload);
  if (!root) {
    return emptyUsage("DeepSeek returned an empty balance response.", "error");
  }
  const windows: HarnessUsageWindow[] = [];
  for (const entry of arrayOf(root.balance_infos)) {
    const row = recordOf(entry);
    if (!row) continue;
    const remaining = num(row.total_balance);
    if (remaining === null) continue;
    const currency = text(row.currency) ?? "CNY";
    windows.push({
      key: `balance-${currency}`,
      label: "API balance",
      usedPercent: null,
      resetsAt: null,
      windowSeconds: null,
      remaining,
      limit: null,
      unit: currency,
    });
  }
  return {
    status: "ok",
    allowance: windows.length > 0 ? "total" : "unknown",
    subscription: "api",
    plan: "DeepSeek API",
    windows,
    stale: false,
    detail:
      windows.length === 0
        ? "No API balance is available for this key."
        : bool(root.is_available)
          ? "Pay-as-you-go balance."
          : "This API key is not currently available.",
    fetchedAt: new Date().toISOString(),
  };
}

export async function probeDeepSeekUsage(apiKey?: string): Promise<HarnessUsage> {
  const key = (apiKey ?? process.env.DEEPSEEK_API_KEY)?.trim();
  if (!key) {
    return emptyUsage("DEEPSEEK_API_KEY is not set, so the API balance cannot be read.");
  }
  const result = await fetchUsageJson(DEEPSEEK_BALANCE_URL, {
    Authorization: `Bearer ${key}`,
    Accept: "application/json",
  });
  if (result.error) {
    return { ...emptyUsage(usageError("DeepSeek", result), "error"), fetchedAt: new Date().toISOString() };
  }
  return parseDeepSeekBalance(result.body);
}

export async function probeDeepSeekModels(deps: ModelProbeDeps): Promise<HarnessModelCatalog> {
  const key = process.env.DEEPSEEK_API_KEY?.trim();
  if (!key) {
    return emptyHarnessModelCatalog(
      "DeepSeek has no sign-in that exposes a model list. Set DEEPSEEK_API_KEY on the runtime, then retry.",
    );
  }
  const response = await deps.fetchJson("https://api.deepseek.com/models", {
    Authorization: `Bearer ${key}`,
    Accept: "application/json",
  });
  const models = parseProviderModels(response.body);
  if (response.error || models.length === 0) {
    return {
      status: response.error ? "error" : "unavailable",
      models: [],
      stale: false,
      checkedAt: null,
      detail: response.error
        ? `DeepSeek's model endpoint is unavailable (${response.error}). Retry.`
        : "DeepSeek returned no models for this key.",
    };
  }
  return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
}

export const dshModule: WorkerHarnessModule = {
  id: "dsh",
  adapter: runDsh,
  // Only the API-key identity has a balance to read.
  usage: (instance) =>
    instance.id.endsWith(API_INSTANCE)
      ? probeDeepSeekUsage()
      : Promise.resolve(emptyUsage("No usage source for this harness yet.")),
  // A configured account's DeepSeek key has the same balance to read.
  credentialUsage: (credential: UsageCredential) =>
    credential.kind === "deepseek_api_key" ? probeDeepSeekUsage(credential.value) : Promise.resolve(null),
  models: (_harness, _configPath, deps) => probeDeepSeekModels(deps),
  ambientInstance(runtimeId: string): HarnessInstance | null {
    // With no config directory, an API key in the environment is the identity.
    if (!process.env.DEEPSEEK_API_KEY?.trim()) return null;
    return {
      id: `${runtimeId}:dsh${API_INSTANCE}`,
      harnessId: "dsh",
      runtimeId,
      name: "DeepSeek API",
      account: null,
      configPath: null,
      profileId: null,
      usage: emptyUsage("API-key balance not refreshed yet."),
    };
  },
};
