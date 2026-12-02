import {
  MACOS_GUEST_LIMIT,
  VIRTUAL_DESKTOP_OPS,
  isViewerOp,
  isVirtualDesktopOp,
  projectVirtualDesktop,
  type VirtualDesktopKind,
  type VirtualDesktopOp,
  type VirtualDesktopViewerOp,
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
    workstreamId?: string;
    op: VirtualDesktopOp | VirtualDesktopViewerOp;
    kind: VirtualDesktopKind;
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
  if (isViewerOp(op) || !isVirtualDesktopOp(op)) return { ok: false, error: `Unknown desktop operation: ${op}. Use ${VIRTUAL_DESKTOP_OPS.join(", ")}.` };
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
    kind: setting.kind,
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

/** Where a workstream's kept desktop stands, as the viewer shows it. */
export type KeptDesktopState = "none" | "suspended" | "starting" | "running" | "unavailable";

export type WorkstreamDesktopResult =
  | { ok: true; state: KeptDesktopState; detail: string }
  | { ok: true; frame: Buffer }
  | { ok: false; status: number; error: string };

/** The operations the user's viewer sends over HTTP. */
export type ViewerRequest = "state" | "resume" | "suspend" | "frame" | "input";

/** How long each viewer operation may take on the worker; opening a suspended machine is the slow one. */
const VIEWER_TIMEOUT: Record<ViewerRequest, number> = { state: 20_000, resume: 3 * MINUTE, suspend: 2 * MINUTE, frame: 30_000, input: 30_000 };

/** The pointer and key events one `input` request may carry, as the viewer sends them. */
function viewerEvents(body: Record<string, unknown>): Record<string, unknown>[] | null {
  const events = body.events;
  if (!Array.isArray(events) || events.length === 0 || events.length > 200) return null;
  const kinds = new Set(["pointer", "scroll", "key", "text"]);
  const clean = events.filter((event): event is Record<string, unknown> => !!event && typeof event === "object" && kinds.has(String((event as { type?: unknown }).type)));
  return clean.length === events.length ? clean : null;
}

/**
 * The user's view of a workstream's kept virtual desktop: its state, opening
 * (resuming) it, its screen as a PNG, input to it, and suspending it again.
 * The worker on the computer that ran the work keeps the screen's address and
 * password to itself: the client only ever talks to this authenticated API.
 */
export async function workstreamDesktop(
  db: Db,
  hub: DesktopHub | null,
  workstreamId: string,
  op: ViewerRequest,
  body: Record<string, unknown> = {},
): Promise<WorkstreamDesktopResult> {
  const row = await db.one<{ configuration: unknown; runtime_id: string | null }>(
    `select p.configuration,
            (select r.runtime_id from runs r where r.workstream_id = w.id and r.runtime_id is not null order by r.created_at desc limit 1) as runtime_id
       from workstreams w join projects p on p.id = w.project_id where w.id = $1`,
    [workstreamId],
  );
  if (!row) return { ok: false, status: 404, error: "Unknown workstream" };
  const setting = projectVirtualDesktop(await effectiveConfiguration(db, row.configuration));
  const unavailable = (detail: string): WorkstreamDesktopResult =>
    op === "state" ? { ok: true, state: "unavailable", detail } : { ok: false, status: 409, error: detail };
  if (!row.runtime_id) return op === "state" ? { ok: true, state: "none", detail: "No run has used a virtual desktop in this workstream." } : unavailable("No run has used a virtual desktop in this workstream.");
  if (!hub) return unavailable("No computer is connected to the control plane.");
  const args: Record<string, unknown> = {};
  if (op === "input") {
    const events = viewerEvents(body);
    if (!events) return { ok: false, status: 400, error: "Send `events`: 1 to 200 pointer, scroll, key or text events." };
    args.events = events;
  }
  const answer = await hub.desktopExec({
    runtimeId: String(row.runtime_id),
    runId: "",
    workstreamId,
    op,
    kind: setting.kind,
    image: setting.image,
    args,
    timeoutMs: VIEWER_TIMEOUT[op],
  });
  if (!answer.ok) return unavailable(answer.detail);
  if (op === "frame") {
    if (!answer.screenshot) return { ok: false, status: 502, error: "The computer sent no picture." };
    return { ok: true, frame: Buffer.from(answer.screenshot.data, "base64") };
  }
  if (op === "state" || op === "resume" || op === "suspend") {
    let state: unknown;
    try {
      state = (JSON.parse(answer.output ?? "{}") as { state?: unknown }).state;
    } catch {
      state = undefined;
    }
    const known: KeptDesktopState[] = ["none", "suspended", "starting", "running"];
    return { ok: true, state: known.find((candidate) => candidate === state) ?? "none", detail: answer.detail };
  }
  return { ok: true, state: "running", detail: answer.detail };
}

/** What each kind of desktop is, as the run brief names it. */
const KIND_BRIEF: Record<VirtualDesktopKind, { what: string; use: string; share: string; open: string; keys: string; limit: string }> = {
  container: {
    what: "a throwaway Linux desktop in a container on the run's computer",
    use: "Use it to launch, see and click through GUI apps (Linux builds, browsers, Electron or cross-platform apps)",
    share: "/workspace",
    open: "an executable or script from this checkout",
    keys: "ctrl+q|return|…",
    limit: "Containers have no fixed limit; each takes up to 2 CPUs and 4 GB.",
  },
  microvm: {
    what: "a throwaway Linux desktop in its own lightweight virtual machine on the run's computer",
    use: "Use it to launch, see and click through GUI apps (Linux builds, browsers, Electron or cross-platform apps)",
    share: "/workspace",
    open: "an executable or script from this checkout",
    keys: "ctrl+q|return|…",
    limit: "Micro virtual machines have no fixed limit; each takes up to 2 CPUs and 4 GB.",
  },
  macos: {
    what: "a throwaway macOS virtual machine on the run's computer",
    use: "Use it to launch, see and click through GUI and macOS apps (including Autopilot's own native app)",
    share: "/Volumes/My Shared Files/worktree",
    open: "an app, bundle or executable from this checkout",
    keys: "cmd+q|return|…",
    limit: `At most ${MACOS_GUEST_LIMIT} macOS desktops run on one Mac at once; when the limit is reached \`start\` says so.`,
  },
};

/** What an engineering run with the desktop tool is told. */
export function desktopPrompt(kind: VirtualDesktopKind): string {
  const brief = KIND_BRIEF[kind];
  const linux = kind !== "macos";
  return `\n\n## Test in a virtual desktop

This project runs apps under test in a virtual desktop: ${brief.what}. ${brief.use} instead of the user's screen. Never open windows, move the pointer or type on the user's own desktop; if the desktop cannot start, say so and stop there rather than falling back to the user's computer.${linux ? " It runs Linux: build the app for Linux (inside the desktop with `exec`, or in this checkout when it targets Linux) — a macOS-only app needs the project's desktop set to macOS." : ""}

    autopilot desktop start                    boot it (the first start prepares the image; status shows progress)
    autopilot desktop open <path> [-- args…]   open ${brief.open} inside it
    autopilot desktop screenshot [--out f.png] capture its screen; publish it with autopilot image add
    autopilot desktop click <x> <y> [--right] [--double]   coordinates in the screenshot's pixels
    autopilot desktop type "<text>"   ·   autopilot desktop key <${brief.keys}>
    autopilot desktop exec -- <command>        run a shell command inside it
    autopilot desktop status   ·   autopilot desktop stop

The checkout is shared into the desktop read-only at ${brief.share}, and \`open\` copies what you name out of it. A server the app needs must listen on an address the desktop can reach (\`status\` names this computer's address as seen from inside); 127.0.0.1 inside the desktop is the desktop itself. ${brief.limit} ${linux ? "When this run ends the desktop is suspended and kept for the user, who opens it from the workstream to try what you built: leave the finished app open in it (`autopilot desktop open`) and do not `stop` the desktop. A kept desktop is deleted when the workstream is merged, archived or discarded; take the screenshots you need before you finish." : "The desktop is deleted when this run ends, whatever happens, so take the screenshots you need before you finish."}`;
}
