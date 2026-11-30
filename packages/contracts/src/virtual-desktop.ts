/**
 * A run's virtual desktop: a throwaway virtual machine on the run's computer
 * where the agent starts, sees and drives the app under test, so it never
 * takes over the user's screen, input or running apps.
 *
 * It is opt-in per project and off by default: the project's configuration
 * carries `virtualDesktop: { enabled: true }`. Only then does an engineering
 * run get the `desktop` tool (`autopilot desktop …`). The worker owns every
 * desktop it starts and deletes it when the run ends, however it ends.
 */

/** The project configuration key that turns the virtual desktop on. */
export const VIRTUAL_DESKTOP_CONFIG_KEY = "virtualDesktop";

/** The guest a desktop starts from when the project names none: a macOS image with a logged-in session. */
export const VIRTUAL_DESKTOP_DEFAULT_IMAGE = "ghcr.io/cirruslabs/macos-sequoia-vanilla:latest";

/**
 * How many macOS guests one Mac may run at once. Apple's licence allows two,
 * and Virtualization.framework refuses a third.
 */
export const MACOS_GUEST_LIMIT = 2;

/** What `autopilot desktop` can do, as the `op` of a `desktop.exec` request. */
export const VIRTUAL_DESKTOP_OPS = ["start", "status", "screenshot", "click", "type", "key", "exec", "open", "stop"] as const;
export type VirtualDesktopOp = (typeof VIRTUAL_DESKTOP_OPS)[number];

/** A project's virtual desktop setting. */
export interface VirtualDesktopSetting {
  enabled: boolean;
  /** The guest image; the default image when the project names none. */
  image: string;
}

/** The virtual desktop setting in a project's configuration: off unless the project turned it on. */
export function projectVirtualDesktop(configuration: unknown): VirtualDesktopSetting {
  const root = configuration && typeof configuration === "object" ? (configuration as Record<string, unknown>) : {};
  const raw = root[VIRTUAL_DESKTOP_CONFIG_KEY];
  const entry = raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  const image = typeof entry.image === "string" && entry.image.trim() ? entry.image.trim() : VIRTUAL_DESKTOP_DEFAULT_IMAGE;
  return { enabled: entry.enabled === true, image };
}

/** Whether a string names a desktop operation. */
export function isVirtualDesktopOp(value: unknown): value is VirtualDesktopOp {
  return typeof value === "string" && (VIRTUAL_DESKTOP_OPS as readonly string[]).includes(value);
}
