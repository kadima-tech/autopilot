import type { DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessUsage } from "@autopilot/contracts";
import type { Adapter } from "../adapters/types";
import type { ModelProbeDeps } from "./model-kit";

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
  /** The live model list for a config directory (or the ambient one). */
  models?(harness: DetectedHarness, configPath: string | null, deps: ModelProbeDeps): Promise<HarnessModelCatalog>;
  /** An identity to report when no config directory exists (an API key in the environment). */
  ambientInstance?(runtimeId: string): HarnessInstance | null;
}
