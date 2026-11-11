import { useEffect, useState } from "react";
import { desktopBridge, type SurfaceMap } from "../lib/desktop";
import { store } from "../lib/store";

const OVERRIDE_KEY = "autopilot.engineering.web";

type SessionLike = Pick<Storage, "getItem" | "setItem" | "removeItem">;

function session(): SessionLike | null {
  try {
    return typeof window === "undefined" ? null : window.sessionStorage;
  } catch {
    return null;
  }
}

/** Whether this window chose to show engineering itself instead of the native view. */
export function readEngineeringOverride(storage: SessionLike | null = session()): boolean {
  try {
    return storage?.getItem(OVERRIDE_KEY) === "1";
  } catch {
    return false;
  }
}

export function writeEngineeringOverride(on: boolean, storage: SessionLike | null = session()): void {
  try {
    if (on) storage?.setItem(OVERRIDE_KEY, "1");
    else storage?.removeItem(OVERRIDE_KEY);
  } catch {
    // Storage can be unavailable; the choice then lasts until reload.
  }
}

/**
 * Whether the engineering screen is served by the desktop shell's native view.
 *
 * `override` is set when the shell hands a route back to the web app (the
 * native view's "Open in web", or a failed launch) or the user picks "Show
 * here instead". It lasts for this window's session, across screen changes,
 * until the native/web preference changes; ⌘1 and the tray still open the
 * native window through the shell.
 */
export function useEngineeringSurface() {
  const [surfaces, setSurfaces] = useState<SurfaceMap>({});
  const [override, setOverrideState] = useState(() => readEngineeringOverride());
  const setOverride = (on: boolean) => {
    writeEngineeringOverride(on);
    setOverrideState(on);
  };

  useEffect(() => {
    const bridge = desktopBridge();
    if (!bridge?.surfaces) return;
    let live = true;
    void bridge
      .surfaces()
      .then((map) => live && setSurfaces(map))
      .catch(() => undefined);
    const offSurfaces = bridge.onSurfaces?.((map) => {
      setSurfaces(map);
      setOverride(false);
    });
    const offNavigate = bridge.onNavigate?.((route) => {
      if (route.screen !== "engineering") return;
      setOverride(true);
      store.set({ view: "workspace" });
    });
    return () => {
      live = false;
      offSurfaces?.();
      offNavigate?.();
    };
  }, []);

  return {
    native: surfaces.engineering === "native" && !override,
    useWebHere: () => setOverride(true),
  };
}

/** Stands in for the engineering screen while the native window serves it. */
export function NativeSurfaceNotice({
  workstreamId,
  onUseWeb,
}: {
  workstreamId: string | null;
  onUseWeb: () => void;
}) {
  const open = () => {
    void desktopBridge()?.navigate?.({ screen: "engineering", workstreamId: workstreamId ?? undefined });
  };

  // Arriving here (tab, board link, palette) means "show me engineering":
  // forward it, including later selection changes.
  useEffect(open, [workstreamId]);

  return (
    <div className="native-surface-notice">
      <div>
        <div className="native-surface-title">Engineering is open in the native window</div>
        <p className="empty-note">
          Approvals, replies, retries, merges and archiving work there. The terminal, images and continuing in a new
          workstream stay here: use “Open in web” in the native window, or show this screen here.
        </p>
        <div className="native-surface-actions">
          <button className="btn primary" onClick={open}>
            Bring native window forward
          </button>
          <button className="btn" onClick={onUseWeb}>
            Show here instead
          </button>
        </div>
      </div>
    </div>
  );
}
