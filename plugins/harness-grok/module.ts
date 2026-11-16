import type { HarnessModel } from "@autopilot/contracts";
import { runGrok } from "./adapter";
import { cleanLines, cliModelCatalog, dedupe, fromId, modelId, stripBullet } from "../../workers/runtime-agent/src/harness-modules/model-kit";
import { harnessConfigEnv } from "../../workers/runtime-agent/src/harness-modules/config-env";
import type { WorkerHarnessModule } from "../../workers/runtime-agent/src/harness-modules/types";

/** Grok Build: driven by its adapter; its CLI lists its own models. */

/**
 * `grok models` prints a "Default model:" line and a bulleted list. The list is
 * the catalog; the default marker remains presentation metadata.
 */
export function parseGrokModels(text: string): HarnessModel[] {
  const lines = cleanLines(text);
  const defaultId = lines
    .map((line) => /^default model:\s*(\S+)/i.exec(line)?.[1] ?? null)
    .find(Boolean);
  const models: HarnessModel[] = [];
  for (const raw of lines) {
    if (/^default model:/i.test(raw)) continue;
    if (!/^([*•]|[-–—])\s+/.test(raw)) continue;
    const line = stripBullet(raw);
    if (!line || /^(available models|models)[:.]?$/i.test(line)) continue;
    const isDefault = /\(default\)$/i.test(line) || line === defaultId;
    const id = modelId(line.replace(/\s*\(default\)$/i, ""));
    if (id) models.push(fromId(id, id, isDefault ? { default: true } : {}));
  }
  return dedupe(models);
}

export const grokModule: WorkerHarnessModule = {
  id: "grok",
  adapter: runGrok,
  models: (harness, configPath, deps) =>
    cliModelCatalog(harness, ["models"], parseGrokModels, harnessConfigEnv("grok", configPath), deps),
};
