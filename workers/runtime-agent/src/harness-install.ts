import { execFile } from "node:child_process";
import { access } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { HARNESS_CATALOG, type HarnessSpec } from "@autopilot/contracts";

const run = promisify(execFile);

/** npm can take a while on a cold cache; the control plane waits 10 minutes. */
const INSTALL_TIMEOUT_MS = 9 * 60_000;

export type InstallPlan =
  | { ok: true; spec: HarnessSpec; npm: string; args: string[] }
  | { ok: false; detail: string };

/**
 * How to install one harness CLI on this machine.
 *
 * The npm next to the running Node is used, so the CLI lands in the same
 * global prefix whose `bin` is already on this worker's PATH. Harnesses
 * without an npm package are refused with their install page.
 */
export function planHarnessInstall(harnessId: string, nodePath = process.execPath): InstallPlan {
  const spec = HARNESS_CATALOG.find((entry) => entry.id === harnessId);
  if (!spec) return { ok: false, detail: `Unknown harness "${harnessId}".` };
  if (!spec.npmPackage) {
    return { ok: false, detail: `${spec.name} can't be installed from here; install it from ${spec.homepage}.` };
  }
  return {
    ok: true,
    spec,
    npm: path.join(path.dirname(nodePath), "npm"),
    args: ["install", "-g", "--no-fund", "--no-audit", spec.npmPackage],
  };
}

/** Run the install; the caller rescans harnesses afterwards. */
export async function installHarness(harnessId: string): Promise<{ ok: boolean; detail: string }> {
  const plan = planHarnessInstall(harnessId);
  if (!plan.ok) return plan;
  // Fall back to npm on PATH when Node was not installed with npm beside it.
  const npm = await access(plan.npm).then(() => plan.npm, () => "npm");
  try {
    await run(npm, plan.args, { timeout: INSTALL_TIMEOUT_MS, maxBuffer: 16 * 1024 * 1024 });
    return { ok: true, detail: `Installed ${plan.spec.name} (${plan.spec.npmPackage}).` };
  } catch (err) {
    const output = err && typeof err === "object" ? `${(err as { stderr?: string }).stderr ?? ""}` : "";
    const reason =
      output.split("\n").map((line) => line.trim()).filter(Boolean).slice(-3).join(" ") ||
      (err instanceof Error ? err.message : String(err));
    const hint = /EACCES|permission denied/i.test(reason)
      ? " npm can't write its global folder on this machine; install it there by hand or fix npm's prefix."
      : "";
    return { ok: false, detail: `Installing ${plan.spec.name} failed: ${reason.slice(0, 400)}${hint}` };
  }
}
