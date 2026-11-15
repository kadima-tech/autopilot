import path from "node:path";
import { harnessDefinition } from "@autopilot/contracts";
import { workerHarness } from "./index";

/**
 * The environment that points a harness CLI at one config directory: the
 * variable its definition declares (the parent for a nested layout such as
 * XDG_CONFIG_HOME/opencode), plus whatever its worker module adds.
 */
export function harnessConfigEnv(harnessId: string, configPath: string | null): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...process.env };
  if (!configPath) return env;
  const layout = harnessDefinition(harnessId)?.configLayout;
  if (layout?.configDirEnv) env[layout.configDirEnv] = layout.subdir ? path.dirname(configPath) : configPath;
  Object.assign(env, workerHarness(harnessId)?.configEnv?.(configPath) ?? {});
  return env;
}
