/**
 * A run's virtual desktop: a throwaway sandbox on the run's computer where the
 * agent starts, sees and drives the app under test, so it never takes over
 * the user's screen, input or running apps.
 *
 * It is opt-in per project and off by default: the project's configuration
 * carries `virtualDesktop: { enabled: true, kind? }`. Only then does an
 * engineering run get the `desktop` tool (`autopilot desktop …`). The worker
 * owns every desktop it starts. A Linux desktop is suspended, not deleted,
 * when its run ends, and kept for the user to open from the workstream; it is
 * deleted when the workstream is merged, archived or discarded.
 *
 * Three kinds, lightest first (`virtual_desktop.rs` holds the Rust port):
 * - `container`: a Linux desktop in a container (Docker). Shares the
 *   container engine's kernel; starts in seconds; no fixed limit.
 * - `microvm`: the same Linux desktop in its own lightweight virtual machine
 *   (Apple's `container`), one kernel per run; no fixed limit.
 * - `macos`: a full macOS virtual machine (Tart), for macOS apps. Apple
 *   allows two per Mac.
 */

/** The project configuration key that turns the virtual desktop on. */
export const VIRTUAL_DESKTOP_CONFIG_KEY = "virtualDesktop";

/** The macOS guest a `macos` desktop starts from when the project names none: a macOS image with a logged-in session. */
export const VIRTUAL_DESKTOP_MACOS_IMAGE = "ghcr.io/cirruslabs/macos-sequoia-vanilla:latest";

/** The Linux desktop image both Linux kinds boot when the project names none; the worker builds it from its own recipe. */
export const VIRTUAL_DESKTOP_LINUX_IMAGE = "autopilot-desktop-linux";

/**
 * How many macOS guests one Mac may run at once. Apple's licence allows two,
 * and Virtualization.framework refuses a third.
 */
export const MACOS_GUEST_LIMIT = 2;

/** The kinds of virtual desktop, lightest first. */
export const VIRTUAL_DESKTOP_KINDS = ["container", "microvm", "macos"] as const;
export type VirtualDesktopKind = (typeof VIRTUAL_DESKTOP_KINDS)[number];

/** The kind a project gets when it names none: the lightest. */
export const VIRTUAL_DESKTOP_DEFAULT_KIND: VirtualDesktopKind = "container";

/** What `autopilot desktop` can do, as the `op` of a `desktop.exec` request. */
export const VIRTUAL_DESKTOP_OPS = ["start", "status", "screenshot", "click", "type", "key", "exec", "open", "stop"] as const;
export type VirtualDesktopOp = (typeof VIRTUAL_DESKTOP_OPS)[number];

/**
 * What the user's viewer can do with a workstream's kept desktop, as the `op`
 * of a `desktop.exec` request: read its state, resume it, show its screen,
 * send input, suspend it, and delete it. The agent's tool never takes these.
 */
export const VIRTUAL_DESKTOP_VIEWER_OPS = ["state", "resume", "frame", "input", "suspend", "release"] as const;
export type VirtualDesktopViewerOp = (typeof VIRTUAL_DESKTOP_VIEWER_OPS)[number];

/** How many suspended desktops one computer keeps at once; the oldest is deleted for a new one. */
export const MAX_KEPT_DESKTOPS = 3;

/** A project's virtual desktop setting. */
export interface VirtualDesktopSetting {
  enabled: boolean;
  kind: VirtualDesktopKind;
  /** The image the chosen kind boots: `image` for macOS, `linuxImage` for the Linux kinds, else the kind's default. */
  image: string;
}

/** Whether a string names a kind of virtual desktop. */
export function isVirtualDesktopKind(value: unknown): value is VirtualDesktopKind {
  return typeof value === "string" && (VIRTUAL_DESKTOP_KINDS as readonly string[]).includes(value);
}

/** The virtual desktop setting in a project's configuration: off unless the project turned it on. */
export function projectVirtualDesktop(configuration: unknown): VirtualDesktopSetting {
  const root = configuration && typeof configuration === "object" ? (configuration as Record<string, unknown>) : {};
  const raw = root[VIRTUAL_DESKTOP_CONFIG_KEY];
  const entry = raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  const kind = isVirtualDesktopKind(entry.kind) ? entry.kind : VIRTUAL_DESKTOP_DEFAULT_KIND;
  const linux = kind !== "macos";
  const named = entry[linux ? "linuxImage" : "image"];
  const image = typeof named === "string" && named.trim() ? named.trim() : linux ? VIRTUAL_DESKTOP_LINUX_IMAGE : VIRTUAL_DESKTOP_MACOS_IMAGE;
  return { enabled: entry.enabled === true, kind, image };
}

/** Whether a string names a desktop operation. */
export function isVirtualDesktopOp(value: unknown): value is VirtualDesktopOp {
  return typeof value === "string" && (VIRTUAL_DESKTOP_OPS as readonly string[]).includes(value);
}

/** Whether a string names an operation of the user's viewer. */
export function isViewerOp(value: unknown): value is VirtualDesktopViewerOp {
  return typeof value === "string" && (VIRTUAL_DESKTOP_VIEWER_OPS as readonly string[]).includes(value);
}
