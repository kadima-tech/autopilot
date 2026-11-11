export type DesktopCommand =
  | "new-task"
  | "new-project"
  | "import-projects"
  | "search"
  | "toggle-sidebar"
  | "show-engineering"
  | "show-planning"
  | "show-projects"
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
}

declare global {
  interface Window {
    autopilotDesktop?: DesktopBridge;
  }
}

export function desktopBridge(): DesktopBridge | undefined {
  return typeof window === "undefined" ? undefined : window.autopilotDesktop;
}
