import { ipcRenderer } from "electron";

type Command =
  | "new-task"
  | "new-project"
  | "import-projects"
  | "search"
  | "toggle-sidebar"
  | "show-engineering"
  | "show-planning"
  | "show-projects"
  | "attention";

interface DesktopBridge {
  isDesktop: true;
  platform: NodeJS.Platform;
  ready(): Promise<string | null>;
  onOpenWorkstream(callback: (workstreamId: string) => void): () => void;
  onCommand(callback: (command: Command) => void): () => void;
  onAttention(
    callback: (state: { total: number; urgent: number; items: Array<Record<string, unknown>> }) => void,
  ): () => void;
  openExternal(url: string): Promise<boolean>;
}

function subscribe<T>(channel: string, callback: (value: T) => void): () => void {
  const listener = (_event: Electron.IpcRendererEvent, value: T) => callback(value);
  ipcRenderer.on(channel, listener);
  return () => ipcRenderer.removeListener(channel, listener);
}

const bridge: DesktopBridge = {
  isDesktop: true,
  platform: process.platform,
  ready: () => ipcRenderer.invoke("autopilot:renderer-ready") as Promise<string | null>,
  onOpenWorkstream: (callback) => subscribe("autopilot:open-workstream", callback),
  onCommand: (callback) => subscribe("autopilot:command", callback),
  onAttention: (callback) => subscribe("autopilot:attention-state", callback),
  openExternal: (url) => ipcRenderer.invoke("autopilot:open-external", url) as Promise<boolean>,
};

// The renderer uses these attributes for the native title bar / traffic-light
// inset. This preload runs before React, so the layout never flashes.
function markDocument() {
  const root = document.documentElement;
  if (!root) return;
  root.dataset.desktop = "true";
  root.dataset.desktopPlatform = process.platform;
}
if (document.readyState === "loading") {
  window.addEventListener("DOMContentLoaded", markDocument, { once: true });
} else {
  markDocument();
}

// `contextBridge` lives in the preload's isolated world. The web app remains a
// normal browser app when this object is absent.
import { contextBridge } from "electron";
contextBridge.exposeInMainWorld("autopilotDesktop", bridge);
