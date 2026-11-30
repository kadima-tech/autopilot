import {
  MACOS_GUEST_LIMIT,
  VIRTUAL_DESKTOP_OPS,
  isVirtualDesktopOp,
  projectVirtualDesktop,
  type VirtualDesktopOp,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { effectiveConfiguration } from "./app-settings";

/**
 * `autopilot desktop <op>`: a run's virtual desktop.
 *
 * The control plane only relays: it checks the run's project still has the
 * virtual desktop turned on, then sends `desktop.exec` to the worker the run
 * is on, which owns the virtual machine and deletes it when the run ends.
 */

/** What this module needs from the worker hub. */
export interface DesktopHub {
  desktopExec(input: {
    runtimeId: string;
    runId: string;
    op: VirtualDesktopOp;
    image: string;
    args: Record<string, unknown>;
    timeoutMs: number;
  }): Promise<{ ok: boolean; detail: string; output?: string; screenshot?: { name: string; mimeType: string; data: string }; exitCode?: number }>;
}

/** Who is asking: the run and the computer it is on. */
export interface DesktopCaller {
  projectId: string;
  runId: string;
  runtimeId: string | null;
}

export type DesktopToolResult =
  | { ok: true; result: { detail: string; output: string; screenshot?: { name: string; mimeType: string; data: string }; exitCode?: number } }
  | { ok: false; error: string };

const MINUTE = 60_000;

/** How long each operation may take on the worker. */
function opTimeout(op: VirtualDesktopOp, body: Record<string, unknown>): number {
  if (op === "start") return 15 * MINUTE;
  if (op === "open") return 5 * MINUTE;
  if (op === "exec") {
    const seconds = Number(body.timeoutSeconds ?? 120);
    return Math.round(Math.min(Math.max(Number.isFinite(seconds) ? seconds : 120, 1), 30 * 60) * 1000);
  }
  return 2 * MINUTE;
}

/** The arguments an operation takes; anything else is dropped before it reaches the worker. */
const OP_ARGS: Record<VirtualDesktopOp, readonly string[]> = {
  start: [],
  status: [],
  screenshot: [],
  stop: [],
  click: ["x", "y", "button", "double"],
  type: ["text"],
  key: ["key"],
  exec: ["command"],
  open: ["path", "args"],
};

export async function desktopTool(
  db: Db,
  hub: DesktopHub | null,
  caller: DesktopCaller,
  op: string,
  body: Record<string, unknown>,
): Promise<DesktopToolResult> {
  if (!isVirtualDesktopOp(op)) return { ok: false, error: `Unknown desktop operation: ${op}. Use ${VIRTUAL_DESKTOP_OPS.join(", ")}.` };
  const project = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [caller.projectId]);
  const setting = projectVirtualDesktop(await effectiveConfiguration(db, project?.configuration));
  // Turning it off applies at once; the worker still deletes a running desktop when the run ends.
  if (!setting.enabled && op !== "stop" && op !== "status") {
    return { ok: false, error: "The virtual desktop is turned off for this project. The user turns it on in the project's settings." };
  }
  if (!caller.runtimeId) return { ok: false, error: "This run is not on a computer, so it has no virtual desktop." };
  if (!hub) return { ok: false, error: "No computer is connected to the control plane." };
  const args = Object.fromEntries(OP_ARGS[op].filter((key) => body[key] !== undefined).map((key) => [key, body[key]]));
  const answer = await hub.desktopExec({
    runtimeId: caller.runtimeId,
    runId: caller.runId,
    op,
    image: setting.image,
    args,
    timeoutMs: opTimeout(op, body),
  });
  if (!answer.ok) return { ok: false, error: answer.detail };
  return {
    ok: true,
    result: {
      detail: answer.detail,
      output: answer.output ?? answer.detail,
      ...(answer.screenshot ? { screenshot: answer.screenshot } : {}),
      ...(answer.exitCode !== undefined ? { exitCode: answer.exitCode } : {}),
    },
  };
}

/** What an engineering run with the desktop tool is told. */
export function desktopPrompt(): string {
  return `\n\n## Test in a virtual desktop

This project runs apps under test in a virtual desktop: a throwaway macOS virtual machine on the run's computer. Use it to launch, see and click through GUI and macOS apps (including Autopilot's own native app) instead of the user's screen. Never open windows, move the pointer or type on the user's own desktop; if the desktop cannot start, say so and stop there rather than falling back to the user's computer.

    autopilot desktop start                    boot it (the first start downloads the guest image; status shows progress)
    autopilot desktop open <path> [-- args…]   open an app, bundle or executable from this checkout inside it
    autopilot desktop screenshot [--out f.png] capture its screen; publish it with autopilot image add
    autopilot desktop click <x> <y> [--right] [--double]   coordinates in the screenshot's pixels
    autopilot desktop type "<text>"   ·   autopilot desktop key <cmd+q|return|…>
    autopilot desktop exec -- <command>        run a shell command inside it
    autopilot desktop status   ·   autopilot desktop stop

Build the app in this checkout first: the checkout is shared into the desktop read-only, and \`open\` copies what you name out of it. A server the app needs must listen on an address the desktop can reach (\`status\` names this computer's address as seen from inside); 127.0.0.1 inside the desktop is the desktop itself. At most ${MACOS_GUEST_LIMIT} macOS desktops run on one Mac at once; when the limit is reached \`start\` says so. The desktop is deleted when this run ends, whatever happens, so take the screenshots you need before you finish.`;
}
