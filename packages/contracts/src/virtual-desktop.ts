

/** The kinds of virtual desktop, lightest first. */
export const VIRTUAL_DESKTOP_KINDS = ["container", "microvm", "macos"] as const;
export type VirtualDesktopKind = (typeof VIRTUAL_DESKTOP_KINDS)[number];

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

/** A project's virtual desktop setting. */
export interface VirtualDesktopSetting {
  enabled: boolean;
  kind: VirtualDesktopKind;
  /** The image the chosen kind boots: `image` for macOS, `linuxImage` for the Linux kinds, else the kind's default. */
  image: string;
}
