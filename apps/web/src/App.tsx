import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";
import { DesignWorkspace } from "./components/DesignWorkspace";
import { NewDesignDialog } from "./components/NewDesignDialog";
import { AttentionChip } from "./components/AttentionChip";
import { BugReportButton } from "./components/BugReportButton";
import { CaptureNotice } from "./components/CaptureNotice";
import { CapturePrompt } from "./components/CapturePrompt";
import { CaptureResolve } from "./components/CaptureResolve";
import { CaptureWorkspace } from "./components/CaptureWorkspace";
import { CommandPalette } from "./components/CommandPalette";
import { HarnessPanel } from "./components/HarnessPanel";
import { DetailPane } from "./components/DetailPane";
import { ImportProjectsDialog } from "./components/ImportProjectsDialog";
import { parseDeepLink, withoutDeepLink } from "./lib/deepLink";
import { NewTaskDialog } from "./components/NewTaskDialog";
import { PaneResizer } from "./components/PaneResizer";
import { ProjectDialog } from "./components/ProjectDialog";
import { ProjectTabs } from "./components/ProjectTabs";
import { PlanningWorkspace } from "./components/PlanningWorkspace";
import { ProjectTaskDetail } from "./components/ProjectTaskDetail";
import { ProjectTaskDialog } from "./components/ProjectTaskDialog";
import { ProjectsView } from "./components/ProjectsView";
import { Sidebar } from "./components/Sidebar";
import { UpdateChip } from "./components/UpdateChip";
import { desktopBridge } from "./lib/desktop";
import { clampPaneWidth, PANE_LIMITS } from "./lib/paneLayout";
import { eventLog, store } from "./lib/store";
import * as I from "./components/icons";

/** Keep enough room for a readable detail pane beside the sidebar. */
const MIN_MAIN_WIDTH = 420;

function useElementWidth(ref: RefObject<HTMLElement | null>): number {
  const [width, setWidth] = useState(0);

  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const measure = () => {
      const next = node.getBoundingClientRect().width;
      setWidth((previous) => (Math.abs(previous - next) < 0.5 ? previous : next));
    };
    measure();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);
      return () => window.removeEventListener("resize", measure);
    }
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [ref]);

  return width;
}

/** The cursor is event-stream state, so only this line re-renders with it. */
function CursorStatus() {
  const cursor = useSyncExternalStore(eventLog.subscribe, eventLog.cursor);
  return <span>cursor {cursor}</span>;
}

export function App() {
  const state = useSyncExternalStore(store.subscribe, store.getSnapshot);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const bodyWidth = useElementWidth(bodyRef);

  // A saved width can be too wide for the current window. Clamp it for display
  // (and for the drag range) without discarding the user's preferred size.
  const sidebarMax =
    bodyWidth > 0
      ? clampPaneWidth(bodyWidth - MIN_MAIN_WIDTH, PANE_LIMITS.sidebar.min, PANE_LIMITS.sidebar.max)
      : PANE_LIMITS.sidebar.max;
  const sidebarWidth = clampPaneWidth(state.sidebarWidth, PANE_LIMITS.sidebar.min, sidebarMax);

  useEffect(() => {
    store.connect();
    return () => store.disconnect();
  }, []);

  useEffect(() => {
    const link = parseDeepLink(window.location.search);
    if (!link) return;
    window.history.replaceState(null, "", withoutDeepLink(window.location.href));
    if (link.screen === "planning") store.set({ view: "board", projectDetailId: null, projectTaskDetailId: null });
    else if (link.screen === "design") store.set({ view: "design" });
    else if (link.screen === "projects") {
      if (link.projectId) store.openProject(link.projectId);
      else store.set({ view: "projects", projectDetailId: null });
    } else if (link.screen === "engineering" || link.workstreamId) store.set({ view: "workspace" });
    if (link.workstreamId) store.focusWorkstream(link.workstreamId);
    else if (link.projectId && link.screen !== "projects") store.set({ projectId: link.projectId });
  }, []);

  // Native menu commands and notification clicks arrive from the Electron
  // main process. They share the same store methods as the in-app controls.
  useEffect(() => {
    const bridge = desktopBridge();
    if (!bridge) return;
    const offOpen = bridge.onOpenWorkstream((id) => store.focusWorkstream(id));
    const offCommand = bridge.onCommand((command) => {
      switch (command) {
        case "new-task":
          if (store.state.view === "design") { store.set({ designNew: true }); break; }
          store.set(
            store.state.view === "board"
              ? {
                  projectTaskNew: true,
                  projectTaskNewStatus: "backlog",
                  projectTaskEditId: null,
                  projectTaskDetailId: null,
                }
              : { composerOpen: true, composerTaskId: null },
          );
          break;
        case "import-projects":
          store.set({ importOpen: true });
          break;
        case "new-project":
          store.set({ projectDialogOpen: true, projectManageId: null });
          break;
        case "search":
          store.set({ paletteOpen: true });
          break;
        case "toggle-sidebar":
          store.set({ sidebarCollapsed: !store.state.sidebarCollapsed });
          break;
        case "show-engineering":
          store.set({ view: "workspace" });
          break;
        case "show-planning":
          store.set({ view: "board", projectDetailId: null, projectTaskDetailId: null });
          if (!store.state.projectTasksLoaded) void store.refreshProjectTasks();
          break;
        case "show-projects":
          store.set({ view: "projects", projectDetailId: null });
          break;
        case "show-design":
          store.set({ view: "design" });
          break;
        case "attention":
          store.focusAttention();
          break;
      }
    });
    // A notification can be clicked while the window is still starting, before
    // React's subscription exists. `ready()` flushes that pending selection.
    void bridge
      .ready()
      .then((id) => {
        if (id) store.focusWorkstream(id);
      })
      .catch(() => undefined);
    return () => {
      offOpen();
      offCommand();
    };
  }, []);

  // A file dropped outside an attachment target must not navigate the app to
  // the file and discard the current view.
  useEffect(() => {
    const swallow = (event: DragEvent) => event.preventDefault();
    window.addEventListener("dragover", swallow);
    window.addEventListener("drop", swallow);
    return () => {
      window.removeEventListener("dragover", swallow);
      window.removeEventListener("drop", swallow);
    };
  }, []);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const meta = event.metaKey || event.ctrlKey;
      if (meta && event.key.toLowerCase() === "k") {
        event.preventDefault();
        store.set({ paletteOpen: !store.state.paletteOpen });
      } else if (meta && event.shiftKey && event.key.toLowerCase() === "n") {
        event.preventDefault();
        store.set({ projectDialogOpen: true, projectManageId: null });
      } else if (meta && event.key.toLowerCase() === "n") {
        event.preventDefault();
        if (store.state.view === "design") { store.set({ designNew: true }); return; }
        store.set(
          store.state.view === "board"
            ? {
                projectTaskNew: true,
                projectTaskNewStatus: "backlog",
                projectTaskEditId: null,
                projectTaskDetailId: null,
              }
            : { composerOpen: true, composerTaskId: null },
        );
      } else if (meta && event.key === "b") {
        event.preventDefault();
        store.set({ sidebarCollapsed: !store.state.sidebarCollapsed });
      } else if (meta && event.key.toLowerCase() === "i") {
        event.preventDefault();
        store.set({ importOpen: !store.state.importOpen });
      } else if (meta && event.shiftKey && event.key.toLowerCase() === "m") {
        // Global capture: available regardless of the current view, and it
        // never asks for a project before accepting the note.
        event.preventDefault();
        if (store.state.captureOpen) store.closeCapture();
        else store.openCapture();
      } else if (event.key === "Escape") {
        store.set({
          paletteOpen: false,
          composerOpen: false,
          composerTaskId: null,
          projectTaskNew: false,
          designNew: false,
          projectTaskEditId: null,
          projectDialogOpen: false,
          projectManageId: null,
          captureOpen: false,
          captureResolveOpen: false,
        });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const visible = store.visibleWorkstreams();
  const selected = store.workstream(store.state.selectedId);
  const composerTask = store.projectTask(state.composerTaskId);
  const online = state.runtimes.filter((r) => r.status === "online").length;
  const capturesAwaiting = state.noteCaptures.filter(
    (capture) => capture.status === "needs_project" || capture.status === "failed",
  ).length;
  const openHarness = state.harnessOpen ? (state.harnesses.find((h) => h.id === state.harnessOpen) ?? null) : null;
  const projectTaskDialogOpen = Boolean(state.projectTaskEditId || state.projectTaskNew);

  return (
    <div className="app">
      <header className="topbar" data-view={state.view}>
        {/* Collapsing the sidebar must not strand the user: this is the way back. */}
        {state.view === "workspace" && state.sidebarCollapsed ? (
          <button
            className="icon-btn sidebar-restore"
            title="Show sidebar (⌘B)"
            aria-label="Show sidebar"
            onClick={() => store.set({ sidebarCollapsed: false })}
          >
            <I.IconPanel size={15} />
          </button>
        ) : null}

        {state.view === "workspace" || state.view === "board" || state.view === "design" ? (
          <ProjectTabs state={state} />
        ) : (
          <div className="board-topbar">
            <I.IconLayers size={14} />
            <span className="board-topbar-title">Projects</span>
            <span className="board-topbar-sub">
              {state.projects.length} project{state.projects.length === 1 ? "" : "s"}
            </span>
          </div>
        )}

        <div className="toolbar">
          <div className="segmented view-switch" role="tablist" aria-label="Workbench view">
            <button
              role="tab"
              aria-selected={state.view === "workspace"}
              data-active={state.view === "workspace"}
              title="Engineering detail view"
              onClick={() => store.set({ view: "workspace" })}
            >
              Engineering
            </button>
            <button role="tab" aria-selected={state.view === "design"} data-active={state.view === "design"}
              title="Design outputs and feedback" onClick={() => store.set({ view: "design" })}>Design</button>
            <button
              role="tab"
              aria-selected={state.view === "board"}
              data-active={state.view === "board"}
              title="Project management board"
              onClick={() => {
                store.set({ view: "board", projectDetailId: null, projectTaskDetailId: null });
                if (!store.state.projectTasksLoaded) void store.refreshProjectTasks();
              }}
            >
              Planning
            </button>
            <button
              role="tab"
              aria-selected={state.view === "projects"}
              data-active={state.view === "projects"}
              title="Portfolio of projects"
              onClick={() => store.set({ view: "projects", projectDetailId: null })}
            >
              Projects
            </button>
          </div>
          <button
            className="btn capture-trigger"
            title="Capture a note from any screen (⌘⇧M)"
            aria-label="Capture a note"
            onClick={() => store.openCapture()}
          >
            <I.IconInbox size={13} />
            Capture
            {capturesAwaiting > 0 ? <span className="count attention">{capturesAwaiting}</span> : null}
          </button>
          <AttentionChip state={state} />
        </div>
      </header>

      {state.connection === "reconnecting" ? (
        <div className="banner offline-banner" role="status">
          <strong>Autopilot's control plane is not responding.</strong> It may have crashed or be restarting — this
          window reconnects automatically, and nothing you typed is lost.
        </div>
      ) : null}

      {state.view === "design" ? (
        <DesignWorkspace state={state} />
      ) : state.view === "board" ? (
        state.projectTaskDetailId ? (
          <ProjectTaskDetail state={state} />
        ) : (
          <PlanningWorkspace state={state} />
        )
      ) : state.view === "projects" ? (
        <ProjectsView state={state} />
      ) : (
        <div
          className="body"
          ref={bodyRef}
          data-sidebar-collapsed={state.sidebarCollapsed}
          style={{
            gridTemplateColumns: state.sidebarCollapsed
              ? "minmax(0, 1fr)"
              : `${sidebarWidth}px var(--splitter-width) minmax(0, 1fr)`,
          }}
        >
          {!state.sidebarCollapsed && (
            <>
              <Sidebar state={state} workstreams={visible} />
              <PaneResizer
                label="Resize sidebar"
                controls="sidebar-pane"
                value={sidebarWidth}
                min={PANE_LIMITS.sidebar.min}
                max={sidebarMax}
                defaultValue={PANE_LIMITS.sidebar.default}
                onChange={(width) => store.set({ sidebarWidth: width })}
              />
            </>
          )}

          <main className="main">
            <DetailPane
              state={state}
              workstream={selected}
              onNewTask={() => store.set({ composerOpen: true, composerTaskId: null })}
            />
          </main>
        </div>
      )}

      <footer className="statusbar">
        <span className="conn" data-state={state.connection}>
          <span className="dot" />
          {state.connection === "live" ? "live" : state.connection === "connecting" ? "connecting" : "reconnecting"}
        </span>
        <CursorStatus />
        {state.uiStall && (
          <button
            className="stall-chip"
            title={`The main thread was blocked for ${state.uiStall.ms}ms in the ${state.uiStall.view} view. This is why clicks stopped responding.`}
            onClick={() => store.set({ uiStall: null })}
          >
            ui stalled {state.uiStall.ms}ms
          </button>
        )}
        <span className="grow" />
        <span>
          {online} runtime{online === 1 ? "" : "s"} online
        </span>
        <span>{visible.length} workstream{visible.length === 1 ? "" : "s"}</span>
        <span className="kbd">⌘K</span>
        <BugReportButton state={state} />
        <UpdateChip />
      </footer>

      {state.designNew ? <NewDesignDialog state={state} /> : null}
      {state.paletteOpen && <CommandPalette state={state} />}
      {state.composerOpen && <NewTaskDialog state={state} projectTask={composerTask} />}
      {projectTaskDialogOpen ? <ProjectTaskDialog state={state} /> : null}
      <ProjectDialog state={state} />
      <ImportProjectsDialog open={state.importOpen} />
      {openHarness ? <HarnessPanel harness={openHarness} /> : null}
      <CaptureWorkspace state={state} />
      <CaptureResolve state={state} />
      <CapturePrompt state={state} />
      <CaptureNotice state={state} />
      {!state.ready && <div className="centered">Connecting…</div>}
    </div>
  );
}
