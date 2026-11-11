import {
  BUG_REPORT_MAX_SCREENSHOT_BYTES,
  type BugReportClientError,
  type BugReportContext,
  type BugReportResult,
} from "@autopilot/contracts";
import { controlPlaneFailure } from "./api";
import { desktopBridge } from "./desktop";
import type { UiState } from "./store";

export interface AppVersionInfo {
  sha: string;
  branch: string;
  startedAt: string;
}

export interface EnvironmentInfo {
  userAgent: string;
  platform: string;
  language: string;
  viewport: string;
  pixelRatio: number;
  timeZone: string;
  url: string;
}

const VIEW_LABEL: Record<UiState["view"], string> = {
  workspace: "Engineering",
  design: "Design",
  board: "Planning",
  projects: "Projects",
};

/** The app has no URL router, so the "route" is derived from the view state. */
export function bugReportRoute(state: UiState): string {
  switch (state.view) {
    case "workspace":
      return state.selectedId ? `engineering/workstream/${state.selectedId}` : "engineering";
    case "design":
      return state.designTaskId ? `design/task/${state.designTaskId}` : "design";
    case "board":
      return state.projectTaskDetailId
        ? `planning/task/${state.projectTaskDetailId}`
        : `planning/${state.planningTab ?? "conversation"}`;
    case "projects":
      return state.projectDetailId
        ? `projects/${state.projectDetailId}/${state.projectDetailTab ?? "overview"}`
        : "projects";
  }
}

export function buildBugReportContext(input: {
  state: UiState;
  version: AppVersionInfo | null;
  shell: BugReportContext["app"]["shell"];
  desktopPlatform: string | null;
  environment: EnvironmentInfo;
  errors: BugReportClientError[];
  now?: Date;
}): BugReportContext {
  const { state } = input;
  const workstream =
    state.view === "workspace" && state.selectedId
      ? (state.workstreams.find((w) => w.id === state.selectedId) ??
        state.archived.find((w) => w.id === state.selectedId) ??
        null)
      : null;
  const taskId =
    state.view === "board" ? state.projectTaskDetailId : state.view === "design" ? (state.designTaskId ?? null) : null;
  const task = taskId
    ? (state.projectTasksFull?.[taskId] ?? state.projectTasks.find((t) => t.id === taskId) ?? null)
    : null;
  const projectId =
    (state.view === "projects" ? state.projectDetailId : null) ??
    workstream?.projectId ??
    task?.projectId ??
    (state.projectId !== "all" ? state.projectId : null);
  const project = projectId ? (state.projects.find((p) => p.id === projectId) ?? null) : null;

  return {
    reportedAt: (input.now ?? new Date()).toISOString(),
    view: {
      name: state.view,
      label: VIEW_LABEL[state.view],
      route: bugReportRoute(state),
      url: input.environment.url,
    },
    selection: {
      projectFilter: state.projectId,
      project: project ? { id: project.id, name: project.name } : projectId ? { id: projectId, name: "(unknown)" } : null,
      workstream: workstream
        ? { id: workstream.id, title: workstream.title, status: workstream.status, branch: workstream.branch }
        : null,
      projectTask: task
        ? { id: task.id, title: task.title, status: task.status }
        : taskId
          ? { id: taskId, title: "(not loaded)" }
          : null,
    },
    app: {
      commit: input.version?.sha ?? "",
      branch: input.version?.branch ?? "",
      startedAt: input.version?.startedAt ?? "",
      shell: input.shell,
      desktopPlatform: input.desktopPlatform,
    },
    runtime: {
      connection: state.connection,
      runtimesOnline: state.runtimes.filter((r) => r.status === "online").length,
      runtimes: state.runtimes.slice(0, 50).map((r) => ({ name: r.name, status: r.status, activeRuns: r.activeRuns, os: r.os })),
      harnesses: state.harnesses
        .filter((h) => h.installed)
        .slice(0, 50)
        .map((h) => ({ id: h.id, name: h.name, status: h.status, version: h.version })),
      uiStall: state.uiStall ? { ms: state.uiStall.ms, view: state.uiStall.view } : null,
    },
    environment: {
      userAgent: input.environment.userAgent,
      platform: input.environment.platform,
      language: input.environment.language,
      viewport: input.environment.viewport,
      pixelRatio: input.environment.pixelRatio,
      timeZone: input.environment.timeZone,
    },
    errors: input.errors,
  };
}

export function currentShell(): { shell: BugReportContext["app"]["shell"]; desktopPlatform: string | null } {
  const bridge = desktopBridge();
  if (!bridge) return { shell: "browser", desktopPlatform: null };
  const tauri = typeof window !== "undefined" && "__TAURI__" in window;
  return { shell: tauri ? "tauri" : "electron", desktopPlatform: bridge.platform };
}

export function currentEnvironment(): EnvironmentInfo {
  return {
    userAgent: navigator.userAgent,
    platform: navigator.platform,
    language: navigator.language,
    viewport: `${window.innerWidth}x${window.innerHeight}`,
    pixelRatio: window.devicePixelRatio,
    timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone ?? "",
    url: window.location.href,
  };
}

export async function fetchAppVersion(): Promise<AppVersionInfo | null> {
  try {
    const res = await fetch("/api/version");
    if (!res.ok) return null;
    const json = await res.json();
    return { sha: String(json.sha ?? ""), branch: String(json.branch ?? ""), startedAt: String(json.startedAt ?? "") };
  } catch {
    return null;
  }
}

export async function submitBugReport(input: {
  title: string;
  description: string;
  context: BugReportContext;
  screenshot: string | null;
}): Promise<{ ok: true; result: BugReportResult } | { ok: false; error: string }> {
  let res: Response;
  try {
    res = await fetch("/api/bug-reports", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(input),
    });
  } catch {
    return { ok: false, error: controlPlaneFailure({ unreachable: true }) };
  }
  const json = await res.json().catch(() => null);
  if (!json) return { ok: false, error: controlPlaneFailure({ status: res.status }) };
  if (!res.ok || json.ok !== true) {
    return { ok: false, error: typeof json.error === "string" ? json.error : `HTTP ${res.status}` };
  }
  return { ok: true, result: json as BugReportResult };
}

/* ------------------------------------------------------------------ */
/* Screenshots                                                          */
/* ------------------------------------------------------------------ */

function blobToDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error ?? new Error("Could not read the screenshot"));
    reader.readAsDataURL(blob);
  });
}

function loadImage(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("Could not decode the screenshot"));
    image.src = src;
  });
}

export function dataUrlBytes(dataUrl: string): number {
  const comma = dataUrl.indexOf(",");
  return Math.floor(((dataUrl.length - comma - 1) * 3) / 4);
}

/** Retina window captures can exceed the upload cap; re-encode smaller until they fit. */
async function fitScreenshot(dataUrl: string): Promise<string> {
  const budget = BUG_REPORT_MAX_SCREENSHOT_BYTES * 0.9;
  if (dataUrlBytes(dataUrl) <= budget) return dataUrl;
  const image = await loadImage(dataUrl);
  let scale = 1;
  let out = dataUrl;
  for (let attempt = 0; attempt < 4 && dataUrlBytes(out) > budget; attempt += 1) {
    scale *= 0.7;
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(image.naturalWidth * scale));
    canvas.height = Math.max(1, Math.round(image.naturalHeight * scale));
    canvas.getContext("2d")!.drawImage(image, 0, 0, canvas.width, canvas.height);
    out = canvas.toDataURL("image/jpeg", 0.85);
  }
  return out;
}

export function canCaptureNatively(): boolean {
  return typeof desktopBridge()?.captureScreenshot === "function";
}

export async function captureNativeScreenshot(timeoutMs = 4000): Promise<string> {
  const capture = desktopBridge()?.captureScreenshot;
  if (!capture) throw new Error("This shell cannot capture screenshots");
  const bytes = await Promise.race([
    capture(),
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error("The screenshot timed out")), timeoutMs)),
  ]);
  return fitScreenshot(await blobToDataUrl(new Blob([bytes], { type: "image/png" })));
}

export function canCaptureDisplay(): boolean {
  return typeof navigator !== "undefined" && typeof navigator.mediaDevices?.getDisplayMedia === "function";
}

/** Browser fallback: the user picks this tab (or a window) in the browser's own share prompt. */
export async function captureDisplayScreenshot(): Promise<string> {
  const stream = await navigator.mediaDevices.getDisplayMedia({
    video: true,
    audio: false,
    preferCurrentTab: true,
  } as DisplayMediaStreamOptions);
  try {
    const video = document.createElement("video");
    video.muted = true;
    video.srcObject = stream;
    await video.play();
    // The first decoded frame can still be the share prompt fading out.
    await new Promise((resolve) => setTimeout(resolve, 250));
    const canvas = document.createElement("canvas");
    canvas.width = video.videoWidth;
    canvas.height = video.videoHeight;
    canvas.getContext("2d")!.drawImage(video, 0, 0);
    video.srcObject = null;
    return fitScreenshot(canvas.toDataURL("image/png"));
  } finally {
    stream.getTracks().forEach((track) => track.stop());
  }
}
