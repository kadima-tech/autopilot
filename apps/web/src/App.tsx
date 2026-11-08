import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";
import { AttentionChip } from "./components/AttentionChip";
import { CommandPalette } from "./components/CommandPalette";
import { HarnessPanel } from "./components/HarnessPanel";
import { DetailPane } from "./components/DetailPane";
import { ImportProjectsDialog } from "./components/ImportProjectsDialog";
import { NewTaskDialog } from "./components/NewTaskDialog";
import { PaneResizer } from "./components/PaneResizer";
import { ProjectTabs } from "./components/ProjectTabs";
import { Sidebar } from "./components/Sidebar";
import { UpdateChip } from "./components/UpdateChip";
import { WorkstreamList } from "./components/WorkstreamList";
import { desktopBridge } from "./lib/desktop";
import { clampPaneWidth, PANE_LIMITS } from "./lib/paneLayout";
import { eventLog, store } from "./lib/store";
import * as I from "./components/icons";

/** Keep enough room for the workstream list and a readable detail pane. */
const MIN_MAIN_WIDTH = 420;
const MIN_DETAIL_WIDTH = 320;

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
  const mainRef = useRef<HTMLElement | null>(null);
  const bodyWidth = useElementWidth(bodyRef);
  const mainWidth = useElementWidth(mainRef);

  // A saved width can be too wide for the current window. Clamp it for display
  // (and for the drag range) without discarding the user's preferred size.
  const sidebarMax =
    bodyWidth > 0
      ? clampPaneWidth(bodyWidth - MIN_MAIN_WIDTH, PANE_LIMITS.sidebar.min, PANE_LIMITS.sidebar.max)
      : PANE_LIMITS.sidebar.max;
  const listMax =
    mainWidth > 0
      ? clampPaneWidth(mainWidth - MIN_DETAIL_WIDTH, PANE_LIMITS.list.min, PANE_LIMITS.list.max)
      : PANE_LIMITS.list.max;
  const sidebarWidth = clampPaneWidth(state.sidebarWidth, PANE_LIMITS.sidebar.min, sidebarMax);
  const listWidth = clampPaneWidth(state.listWidth, PANE_LIMITS.list.min, listMax);

  useEffect(() => {
    store.connect();
    return () => store.disconnect();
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
          store.set({ composerOpen: true });
          break;
        case "search":
          store.set({ paletteOpen: true });
          break;
        case "monitor":
          store.set({ mode: "monitor" });
          break;
        case "focus":
          store.set({ mode: "focus" });
          break;
        case "toggle-sidebar":
          store.set({ sidebarCollapsed: !store.state.sidebarCollapsed });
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
      } else if (meta && event.key.toLowerCase() === "n") {
        event.preventDefault();
        store.set({ composerOpen: true });
      } else if (meta && event.key === "1") {
        event.preventDefault();
        store.set({ mode: "monitor" });
      } else if (meta && event.key === "2") {
        event.preventDefault();
        store.set({ mode: "focus" });
      } else if (meta && event.key === "b") {
        event.preventDefault();
        store.set({ sidebarCollapsed: !store.state.sidebarCollapsed });
      } else if (meta && event.key.toLowerCase() === "i") {
        event.preventDefault();
        store.set({ importOpen: !store.state.importOpen });
      } else if (event.key === "Escape") {
        store.set({ paletteOpen: false, composerOpen: false });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const visible = store.visibleWorkstreams();
  const selected = store.workstream(store.state.selectedId);
  const online = state.runtimes.filter((r) => r.status === "online").length;
  const openHarness = state.harnessOpen ? (state.harnesses.find((h) => h.id === state.harnessOpen) ?? null) : null;

  return (
    <div className="app">
      <header className="topbar">
        {/* Collapsing the sidebar must not strand the user: this is the way back. */}
        {state.sidebarCollapsed ? (
          <button
            className="icon-btn sidebar-restore"
            title="Show sidebar (⌘B)"
            aria-label="Show sidebar"
            onClick={() => store.set({ sidebarCollapsed: false })}
          >
            <I.IconPanel size={15} />
          </button>
        ) : null}

        {/* The supplied logo is a lockup (mark + wordmark), so it replaces the
            text rather than sitting next to it. */}
        <div className="brand">
          <img className="brand-logo" src="/logo.webp" alt="Autopilot" />
        </div>

        <ProjectTabs state={state} />

        <div className="toolbar">
          <div className="segmented" role="group" aria-label="View mode">
            <button data-active={state.mode === "monitor"} onClick={() => store.set({ mode: "monitor" })} title="Monitor (⌘1)">
              Monitor
            </button>
            <button data-active={state.mode === "focus"} onClick={() => store.set({ mode: "focus" })} title="Focus (⌘2)">
              Focus
            </button>
          </div>

          <button className="btn" onClick={() => store.set({ paletteOpen: true })}>
            <I.IconSearch size={13} />
            Search
            <span className="kbd">⌘K</span>
          </button>

          <button className="btn primary" onClick={() => store.set({ composerOpen: true })}>
            <I.IconPlus size={13} />
            New task
          </button>

          <AttentionChip state={state} />
          <UpdateChip />
        </div>
      </header>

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

        <main
          className={`main ${state.mode === "monitor" ? "monitor" : ""}`}
          ref={mainRef}
          style={
            state.mode === "focus"
              ? { gridTemplateColumns: `${listWidth}px var(--splitter-width) minmax(0, 1fr)` }
              : undefined
          }
        >
          {state.mode === "focus" ? (
            <>
              <WorkstreamList state={state} workstreams={visible} />
              <PaneResizer
                label="Resize workstream list"
                controls="workstream-list-pane"
                value={listWidth}
                min={PANE_LIMITS.list.min}
                max={listMax}
                defaultValue={PANE_LIMITS.list.default}
                onChange={(width) => store.set({ listWidth: width })}
              />
              <DetailPane state={state} workstream={selected} onNewTask={() => store.set({ composerOpen: true })} />
            </>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", minHeight: 0, minWidth: 0 }}>
              <WorkstreamList state={state} workstreams={visible} wide />
            </div>
          )}
        </main>
      </div>

      <footer className="statusbar">
        <span className="conn" data-state={state.connection}>
          <span className="dot" />
          {state.connection === "live" ? "live" : state.connection === "connecting" ? "connecting" : "reconnecting"}
        </span>
        <CursorStatus />
        <span className="grow" />
        <span>
          {online} runtime{online === 1 ? "" : "s"} online
        </span>
        <span>{visible.length} workstream{visible.length === 1 ? "" : "s"}</span>
        <span className="kbd">⌘K</span>
      </footer>

      {state.paletteOpen && <CommandPalette state={state} />}
      {state.composerOpen && <NewTaskDialog state={state} />}
      <ImportProjectsDialog open={state.importOpen} />
      {openHarness ? <HarnessPanel harness={openHarness} /> : null}
      {!state.ready && <div className="centered">Connecting…</div>}
    </div>
  );
}
