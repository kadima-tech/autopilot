import { useEffect, useState } from "react";
import { desktopBridge, type SurfaceMap } from "../lib/desktop";
import { store, type UiState } from "../lib/store";

/**
 * Whether the engineering screen is served by the desktop shell's native view.
 *
 * `override` is set when the shell hands a route back to the web app (the
 * native view's "Open in web", or a failed native launch); it lasts until the
 * user leaves the engineering screen.
 */
export function useEngineeringSurface(view: UiState["view"]) {
  const [surfaces, setSurfaces] = useState<SurfaceMap>({});
  const [override, setOverride] = useState(false);

  useEffect(() => {
    const bridge = desktopBridge();
    if (!bridge?.surfaces) return;
    let live = true;
    void bridge
      .surfaces()
      .then((map) => live && setSurfaces(map))
      .catch(() => undefined);
    const offSurfaces = bridge.onSurfaces?.((map) => setSurfaces(map));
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

  useEffect(() => {
    if (view !== "workspace") setOverride(false);
  }, [view]);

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
          The native view is a read-only preview. Approvals, replies, the terminal and merging stay here: use
          “Open in web” in the native window, or show this screen here for now.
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
