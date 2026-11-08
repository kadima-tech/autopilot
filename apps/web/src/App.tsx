import { useEffect, useSyncExternalStore } from "react";
import { AttentionChip } from "./components/AttentionChip";
import { CommandPalette } from "./components/CommandPalette";
import { HarnessPanel } from "./components/HarnessPanel";
import { DetailPane } from "./components/DetailPane";
import { NewTaskDialog } from "./components/NewTaskDialog";
import { Sidebar } from "./components/Sidebar";
import { UpdateChip } from "./components/UpdateChip";
import { WorkstreamList } from "./components/WorkstreamList";
import { desktopBridge } from "./lib/desktop";
import { store } from "./lib/store";
import * as I from "./components/icons";

export function App() {
  const state = useSyncExternalStore(store.subscribe, store.getSnapshot);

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

        <nav className="tabs">
          <button className="tab" data-active={state.projectId === "all"} onClick={() => store.set({ projectId: "all" })}>
            All Work
          </button>
          {state.projects.map((project) => (
            <button
              key={project.id}
              className="tab"
              data-active={state.projectId === project.id}
              onClick={() => store.set({ projectId: project.id })}
            >
              <span className="dot" />
              {project.name}
            </button>
          ))}
        </nav>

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
        style={{ gridTemplateColumns: state.sidebarCollapsed ? "1fr" : "296px 1fr" }}
      >
        {!state.sidebarCollapsed && <Sidebar state={state} workstreams={visible} />}

        <main className={`main ${state.mode === "monitor" ? "monitor" : ""}`}>
          {state.mode === "focus" && <WorkstreamList state={state} workstreams={visible} />}
          {state.mode === "monitor" && (
            <div style={{ display: "flex", flexDirection: "column", minHeight: 0 }}>
              <WorkstreamList state={state} workstreams={visible} wide />
            </div>
          )}
          {state.mode === "focus" && <DetailPane state={state} workstream={selected} onNewTask={() => store.set({ composerOpen: true })} />}
        </main>
      </div>

      <footer className="statusbar">
        <span className="conn" data-state={state.connection}>
          <span className="dot" />
          {state.connection === "live" ? "live" : state.connection === "connecting" ? "connecting" : "reconnecting"}
        </span>
        <span>cursor {state.cursor}</span>
        <span className="grow" />
        <span>
          {online} runtime{online === 1 ? "" : "s"} online
        </span>
        <span>{visible.length} workstream{visible.length === 1 ? "" : "s"}</span>
        <span className="kbd">⌘K</span>
      </footer>

      {state.paletteOpen && <CommandPalette state={state} />}
      {state.composerOpen && <NewTaskDialog state={state} />}
      {openHarness ? <HarnessPanel harness={openHarness} /> : null}
      {!state.ready && <div className="centered">Connecting…</div>}
    </div>
  );
}
