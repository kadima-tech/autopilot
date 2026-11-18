import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fillCommandPlaceholders, splitCommandLine } from "@autopilot/contracts";
import { workstreamHome, type GitTransportConfig } from "./git-workspace.js";

/** A playbook command a reviewer asked to run in a workstream's checkout. */
export interface WorkspaceExecRequest {
  workstreamId: string;
  action: string;
  command: string;
  workspace?: string;
  route?: string;
  /** Start the command and return, for an app that keeps running. */
  detached: boolean;
}

export interface WorkspaceExecResult {
  ok: boolean;
  detail: string;
  output?: string;
  screenshot?: { name: string; mimeType: string; data: string };
}

const OUTPUT_TAIL = 6000;
/** Under the control plane's 15-minute wait, so the command is killed here first. */
const RUN_LIMIT_MS = 14 * 60 * 1000;
const MAX_SCREENSHOT_BYTES = 8 * 1024 * 1024;

/**
 * Run one playbook command in the workstream's checkout, without a shell.
 *
 * The checkout is the path the control plane named (a shared data directory) or
 * this runtime's own worktree. `{out}` is a PNG to write and `{route}` the
 * screen, for a capture. A missing checkout, a command that cannot start and a
 * non-zero exit are all answered, never thrown, so the reviewer sees why.
 */
export async function execInWorkspace(
  request: WorkspaceExecRequest,
  transport: GitTransportConfig,
  limitMs = RUN_LIMIT_MS,
): Promise<WorkspaceExecResult> {
  const cwd = request.workspace && existsSync(request.workspace) ? request.workspace : workstreamHome(transport, request.workstreamId);
  if (!existsSync(cwd)) {
    return { ok: false, detail: "This computer has no checkout of the workstream. Run the work here first, or use the computer that ran it." };
  }
  const capture = request.action === "capture";
  const dir = capture ? await mkdtemp(path.join(os.tmpdir(), "autopilot-verify-")) : null;
  const out = dir ? path.join(dir, "screenshot.png") : "";
  try {
    const argv = fillCommandPlaceholders(splitCommandLine(request.command), { out, route: request.route ?? "" });
    const [bin, ...args] = argv;
    if (!bin) return { ok: false, detail: "The playbook command is empty." };

    if (request.detached) {
      return await new Promise((resolve) => {
        const child = spawn(bin, args, { cwd, detached: true, stdio: "ignore" });
        child.once("error", (err) => resolve({ ok: false, detail: `Could not start \`${bin}\`: ${err.message}` }));
        child.once("spawn", () => {
          child.unref();
          resolve({ ok: true, detail: `Started \`${bin}\` (pid ${child.pid}) on this computer.` });
        });
      });
    }

    const finished = await new Promise<{ code: number | null; output: string; error?: string }>((resolve) => {
      let output = "";
      const keep = (chunk: unknown) => {
        output = (output + String(chunk)).slice(-OUTPUT_TAIL);
      };
      const child = spawn(bin, args, { cwd, stdio: ["ignore", "pipe", "pipe"] });
      child.stdout.on("data", keep);
      child.stderr.on("data", keep);
      const timer = setTimeout(() => child.kill("SIGKILL"), limitMs);
      child.once("error", (err) => {
        clearTimeout(timer);
        resolve({ code: null, output, error: err.message });
      });
      child.once("close", (code) => {
        clearTimeout(timer);
        resolve({ code, output });
      });
    });
    if (finished.error) return { ok: false, detail: `Could not start \`${bin}\`: ${finished.error}` };
    const ok = finished.code === 0;
    const detail = ok ? "Finished successfully." : finished.code === null ? "Stopped before it finished (time limit)." : `Exited with status ${finished.code}.`;
    if (!ok || !capture) return { ok, detail, output: finished.output };

    const png = await readFile(out).catch(() => null);
    if (!png) return { ok: false, detail: "The command finished but wrote no screenshot to {out}.", output: finished.output };
    if (png.length > MAX_SCREENSHOT_BYTES) return { ok: false, detail: "The screenshot is too large to attach.", output: finished.output };
    return {
      ok: true,
      detail,
      output: finished.output,
      screenshot: { name: `${request.route ? request.route.replace(/[^A-Za-z0-9_-]+/g, "-") : "screenshot"}.png`, mimeType: "image/png", data: png.toString("base64") },
    };
  } finally {
    if (dir) await rm(dir, { recursive: true, force: true }).catch(() => undefined);
  }
}
