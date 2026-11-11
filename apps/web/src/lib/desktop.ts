export type DesktopCommand =
  | "new-task"
  | "new-project"
  | "import-projects"
  | "search"
  | "toggle-sidebar"
  | "show-engineering"
  | "show-planning"
  | "show-projects"
  | "show-design"
  | "attention";

export interface DesktopAttentionState {
  total: number;
  urgent: number;
  items: Array<{
    key: string;
    workstreamId: string;
    workstreamTitle: string;
    title: string;
    severity: "urgent" | "normal" | "low";
    kind: string;
  }>;
}

/** A top-level screen the desktop shell can route to a web or native implementation. */
export type DesktopScreen = "engineering" | "planning" | "projects" | "design";
export type SurfaceImplementation = "web" | "native";
export type SurfaceMap = Partial<Record<DesktopScreen, SurfaceImplementation>>;

export interface DesktopRoute {
  screen: DesktopScreen;
  workstreamId?: string;
}

/**
 * The bridge is injected by the Electron preload. It is optional on purpose:
 * the same web app still runs in a browser, where these affordances simply do
 * not exist.
 */
export interface DesktopBridge {
  isDesktop: true;
  platform: string;
  /** Resolves with a workstream requested before React mounted, if any. */
  ready(): Promise<string | null>;
  onOpenWorkstream(callback: (workstreamId: string) => void): () => void;
  onCommand(callback: (command: DesktopCommand) => void): () => void;
  onAttention(callback: (state: DesktopAttentionState) => void): () => void;
  openExternal(url: string): Promise<boolean>;
  /** PNG bytes of the app window. Absent in shells that cannot capture it. */
  captureScreenshot?(): Promise<ArrayBuffer>;
  /** Tauri only (the Electron preload has no native surfaces). */
  surfaces?(): Promise<SurfaceMap>;
  /** Resolves true when a native surface took the route. */
  navigate?(route: DesktopRoute): Promise<boolean>;
  onSurfaces?(callback: (surfaces: SurfaceMap) => void): () => void;
  /** The shell asks the web app to render a route itself, even if it is native. */
  onNavigate?(callback: (route: DesktopRoute) => void): () => void;
}

declare global {
  interface Window {
    autopilotDesktop?: DesktopBridge;
  }
}

export function desktopBridge(): DesktopBridge | undefined {
  return typeof window === "undefined" ? undefined : window.autopilotDesktop;
}
