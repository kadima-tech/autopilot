import type { DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessUsage } from "@autopilot/contracts";
import type { Adapter } from "../adapters/types";
import type { ModelProbeDeps } from "./model-kit";

/**
 * A configured account's credential, decrypted in memory to read its
 * allowance. `kind` is the credential method's kind (`claude_code_oauth_token`,
 * `deepseek_api_key`, …) or `broker` for an access token the credential broker
 * minted for a subscription. The value is never logged or returned.
 */
export interface UsageCredential {
  kind: string;
  value: string;
  /** The vendor account a broker token belongs to, when the broker knows it. */
  accountId: string | null;
  /** The plan the broker recorded for the account, when it knows it. */
  plan: string | null;
}

/**
 * What the worker does for one harness, as opposed to what the harness is
 * (its `HarnessDefinition` in contracts). Shared code calls these hooks by id;
 * a hook a harness does not provide falls back to a neutral default.
 */
export interface WorkerHarnessModule {
  /** The `HarnessDefinition` id (and adapter name). */
  id: string;
  /** Drives one run. */
  adapter: Adapter;
  /** Extra variables beyond the declared `configLayout.configDirEnv`. */
  configEnv?(configPath: string): NodeJS.ProcessEnv;
  /** The signed-in identity of a config directory (an email, an organisation). */
  account?(configDir: string): Promise<string | null>;
  /** The allowance of one instance; read-only, never refreshes a credential. */
  usage?(instance: HarnessInstance): Promise<HarnessUsage>;
  /**
   * The allowance of a configured account, read with its own credential;
   * read-only, never refreshes a credential. Null when this harness has no
   * usage source for that kind of credential.
   */
  credentialUsage?(credential: UsageCredential): Promise<HarnessUsage | null>;
  /** The live model list for a config directory (or the ambient one). */
  models?(harness: DetectedHarness, configPath: string | null, deps: ModelProbeDeps): Promise<HarnessModelCatalog>;
  /** An identity to report when no config directory exists (an API key in the environment). */
  ambientInstance?(runtimeId: string): HarnessInstance | null;
}
