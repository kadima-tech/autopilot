/**
 * Pane widths are a desktop-layout preference, not server state. Keep the
 * limits here so the drag handle, keyboard stepping and stored values agree.
 */
export interface PaneLayout {
  sidebarWidth: number;
  listWidth: number;
}

export const PANE_LIMITS = {
  sidebar: { min: 220, max: 560, default: 296 },
  list: { min: 260, max: 760, default: 348 },
} as const;

const STORAGE_KEY = "autopilot:pane-layout:v1";

export function clampPaneWidth(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

function readWidth(value: unknown, fallback: number, min: number, max: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback;
  return Math.round(clampPaneWidth(value, min, max));
}

export function loadPaneLayout(): PaneLayout {
  const fallback: PaneLayout = {
    sidebarWidth: PANE_LIMITS.sidebar.default,
    listWidth: PANE_LIMITS.list.default,
  };
  if (typeof window === "undefined") return fallback;
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw) as Partial<PaneLayout>;
    return {
      sidebarWidth: readWidth(
        parsed.sidebarWidth,
        PANE_LIMITS.sidebar.default,
        PANE_LIMITS.sidebar.min,
        PANE_LIMITS.sidebar.max,
      ),
      listWidth: readWidth(parsed.listWidth, PANE_LIMITS.list.default, PANE_LIMITS.list.min, PANE_LIMITS.list.max),
    };
  } catch {
    // Private mode and a corrupt value should both fall back to the defaults.
    return fallback;
  }
}

export function savePaneLayout(layout: PaneLayout): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(layout));
  } catch {
    // Layout persistence is a convenience; it must never break the app.
  }
}
