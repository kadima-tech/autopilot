import type { HarnessModel } from "@autopilot/contracts";
import { runAntigravity } from "./adapter";
import { cleanLines, cliModelCatalog, dedupe, fromId, modelId, stripBullet } from "../../workers/runtime-agent/src/harness-modules/model-kit";
import { harnessConfigEnv } from "../../workers/runtime-agent/src/harness-modules/config-env";
import type { WorkerHarnessModule } from "../../workers/runtime-agent/src/harness-modules/types";

/** Antigravity: driven by its adapter; its CLI lists its own models. */

/**
 * Antigravity's `agy models` has evolved between releases. Accept both a
 * bulleted list and the bare-id form, while refusing prose headings.
 */
export function parseAntigravityModels(text: string): HarnessModel[] {
  const models: HarnessModel[] = [];
  for (const raw of cleanLines(text)) {
    if (/^(available models|models)[:.]?$/i.test(raw)) continue;
    if (/^default model:/i.test(raw)) continue;
    const line = /^([*•]|[-–—])\s+/.test(raw) ? stripBullet(raw) : raw;
    if (!line || /\s{2,}/.test(line) || /^[a-z ]+:$/i.test(line)) continue;
    const first = line.split(/\s+/)[0]?.replace(/\(default\)$/i, "");
    const id = modelId(first);
    if (!id || !/^[A-Za-z0-9][A-Za-z0-9_.:/@+-]*$/.test(id)) continue;
    models.push(fromId(id, id, /\(default\)/i.test(line) ? { default: true } : {}));
  }
  return dedupe(models);
}

export const antigravityModule: WorkerHarnessModule = {
  id: "antigravity",
  adapter: runAntigravity,
  models: (harness, configPath, deps) =>
    cliModelCatalog(harness, ["models"], parseAntigravityModels, harnessConfigEnv("antigravity", configPath), deps),
};
