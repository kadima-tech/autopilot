import type { HarnessModel } from "@autopilot/contracts";
import { runOpenCode } from "./adapter";
import { cleanLines, cliModelCatalog, dedupe, fromId, modelId, stripBullet } from "../../workers/runtime-agent/src/harness-modules/model-kit";
import { harnessConfigEnv } from "../../workers/runtime-agent/src/harness-modules/config-env";
import type { WorkerHarnessModule } from "../../workers/runtime-agent/src/harness-modules/types";

/** OpenCode: driven by its adapter; its CLI lists its own models. */

/**
 * `opencode models` prints one `provider/model` per line. Metadata lines are
 * ignored rather than turned into fake models.
 */
export function parseOpencodeModels(text: string): HarnessModel[] {
  const models: HarnessModel[] = [];
  for (const raw of cleanLines(text)) {
    const line = stripBullet(raw);
    const match = /^([A-Za-z0-9_.-]+\/[A-Za-z0-9_.:/@+-]+)$/.exec(line);
    if (match) models.push(fromId(match[1]));
  }
  return dedupe(models);
}

export const opencodeModule: WorkerHarnessModule = {
  id: "opencode",
  adapter: runOpenCode,
  models: (harness, configPath, deps) =>
    cliModelCatalog(harness, ["models"], parseOpencodeModels, harnessConfigEnv("opencode", configPath), deps),
};
