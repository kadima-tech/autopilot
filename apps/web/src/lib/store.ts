import type {
  AttentionItem,
  HarnessView,
  ProviderStatus,
  ProjectView,
  RuntimeView,
  Snapshot,
  StoredEvent,
  WorkstreamView,
} from "@autopilot/contracts";
import { loadPaneLayout, savePaneLayout } from "./paneLayout";

export type GroupKey = "needs_action" | "running" | "ready" | "queued" | "recent" | "archived";

export interface UiState {
  ready: boolean;
  cursor: number;
  projects: ProjectView[];
  workstreams: WorkstreamView[];
  archived: WorkstreamView[];
  archivedLoaded: boolean;
  runtimes: RuntimeView[];
  harnesses: HarnessView[];
  providers: ProviderStatus[];
  events: StoredEvent[];
  connection: "connecting" | "live" | "reconnecting";
  selectedId: string | null;
  projectId: string | "all";
  mode: "focus" | "monitor";
  groups: Record<GroupKey, boolean>;
  paletteOpen: boolean;
  sidebarCollapsed: boolean;
  /** Persisted desktop layout widths, in CSS pixels. */
  sidebarWidth: number;
  listWidth: number;
  composerOpen: boolean;
  /** Harness id whose settings panel is open. */
  harnessOpen: string | null;
  error: string | null;
  banner: string | null;
}

const initial: UiState = {
  ready: false,
  cursor: 0,
  projects: [],
  workstreams: [],
  archived: [],
  archivedLoaded: false,
  runtimes: [],
  harnesses: [],
  providers: [],
  events: [],
  connection: "connecting",
  selectedId: null,
  projectId: "all",
  mode: "focus",
  groups: { needs_action: true, running: true, ready: false, queued: false, recent: false, archived: false },
  paletteOpen: false,
  sidebarCollapsed: false,
  ...loadPaneLayout(),
  composerOpen: false,
  harnessOpen: null,
  error: null,
  banner: null,
};

type Listener = () => void;

/** Adapters this machine can drive right now: detected, healthy, and implemented. */
export function readyHarnesses(state: UiState): Array<HarnessView & { adapter: string }> {
  return state.harnesses.filter((h) => h.status === "ready" && h.adapter) as Array<
    HarnessView & { adapter: string }
  >;
}

class Store {
  state: UiState = initial;
  private listeners = new Set<Listener>();
  private source: EventSource | null = null;
  /**
   * A native notification can be clicked before the first snapshot arrives.
   * Remember the request until the workstream exists instead of letting the
   * snapshot's default selection overwrite it.
   */
  private pendingFocusId: string | null = null;

  subscribe = (fn: Listener) => {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  };

  getSnapshot = () => this.state;

  set(patch: Partial<UiState>) {
    const previous = this.state;
    const next = { ...previous, ...patch };
    this.state = next;
    // Widths change continuously while dragging; storing the two numbers is
    // cheap and means a reload or a second window keeps the same layout.
    if (next.sidebarWidth !== previous.sidebarWidth || next.listWidth !== previous.listWidth) {
      savePaneLayout({ sidebarWidth: next.sidebarWidth, listWidth: next.listWidth });
    }
    for (const fn of this.listeners) fn();
  }

  project(id: string) {
    return this.state.projects.find((p) => p.id === id) ?? null;
  }

  workstream(id: string | null) {
    if (!id) return null;
    return (
      this.state.workstreams.find((w) => w.id === id) ??
      this.state.archived.find((w) => w.id === id) ??
      null
    );
  }

  visibleWorkstreams(): WorkstreamView[] {
    const { projectId, workstreams } = this.state;
    return projectId === "all" ? workstreams : workstreams.filter((w) => w.projectId === projectId);
  }

  eventsFor(workstreamId: string | null): StoredEvent[] {
    if (!workstreamId) return [];
    return this.state.events.filter((e) => e.workstreamId === workstreamId);
  }

  /** Select a workstream and clear any project filter that would hide it. */
  focusWorkstream(id: string) {
    const ws = this.workstream(id);
    if (!ws) {
      this.pendingFocusId = id;
      return;
    }
    this.pendingFocusId = null;
    this.set({
      selectedId: id,
      projectId: this.state.projectId === "all" ? "all" : ws.projectId,
      mode: "focus",
    });
  }

  /** Attention sorted the way the sidebar reads it: urgent, then oldest. */
  firstAttention(): { workstream: WorkstreamView; item: AttentionItem } | null {
    const rows: Array<{ workstream: WorkstreamView; item: AttentionItem }> = [];
    for (const workstream of this.state.workstreams) {
      for (const item of workstream.attentions) rows.push({ workstream, item });
    }
    const rank = { urgent: 0, normal: 1, low: 2 } as const;
    rows.sort((a, b) => {
      const bySeverity = rank[a.item.severity] - rank[b.item.severity];
      if (bySeverity !== 0) return bySeverity;
      return a.item.createdAt.localeCompare(b.item.createdAt);
    });
    return rows[0] ?? null;
  }

  /** Reveal the Needs Action group and open its most urgent item. */
  focusAttention(): boolean {
    const first = this.firstAttention();
    if (!first) return false;
    this.set({
      sidebarCollapsed: false,
      groups: { ...this.state.groups, needs_action: true },
    });
    this.focusWorkstream(first.workstream.id);
    return true;
  }

  applySnapshot(snapshot: Snapshot) {
    const pending = this.pendingFocusId
      ? snapshot.workstreams.find((w) => w.id === this.pendingFocusId)
      : null;
    if (pending) this.pendingFocusId = null;
    const stillSelected =
      !pending && this.state.selectedId && snapshot.workstreams.some((w) => w.id === this.state.selectedId);
    this.set({
      ready: true,
      cursor: Math.max(this.state.cursor, snapshot.cursor),
      projects: snapshot.projects,
      workstreams: snapshot.workstreams,
      runtimes: snapshot.runtimes,
      projectId: pending ? pending.projectId : this.state.projectId,
      selectedId: pending
        ? pending.id
        : stillSelected
          ? this.state.selectedId
          : (snapshot.workstreams[0]?.id ?? null),
    });
  }

  upsertWorkstream(ws: WorkstreamView) {
    const rest = this.state.workstreams.filter((w) => w.id !== ws.id);
    const archivedRest = this.state.archived.filter((w) => w.id !== ws.id);

    if (ws.archived) {
      const archived = [ws, ...archivedRest].sort((a, b) => (a.updatedAt < b.updatedAt ? 1 : -1));
      const selectedId = this.state.selectedId === ws.id ? (rest[0]?.id ?? null) : this.state.selectedId;
      this.set({ workstreams: rest, archived, selectedId });
      return;
    }

    const workstreams = [ws, ...rest].sort((a, b) => (a.updatedAt < b.updatedAt ? 1 : -1));
    const pending = this.pendingFocusId === ws.id;
    if (pending) this.pendingFocusId = null;
    this.set({
      workstreams,
      archived: archivedRest,
      selectedId: pending ? ws.id : (this.state.selectedId ?? ws.id),
      projectId: pending && this.state.projectId !== "all" ? ws.projectId : this.state.projectId,
    });
  }

  appendEvent(event: StoredEvent) {
    if (this.state.events.some((e) => e.seq === event.seq)) return;
    const events = [...this.state.events, event].slice(-4000);
    this.set({ events, cursor: Math.max(this.state.cursor, event.seq) });
  }

  /** Adapters this machine can drive right now (harness detected + healthy). */
  readyHarnesses(): Array<HarnessView & { adapter: string }> {
    return readyHarnesses(this.state);
  }

  async refreshHarnesses() {
    try {
      const res = await fetch("/api/harnesses");
      const data = await res.json();
      this.set({ harnesses: data.harnesses ?? [] });
    } catch {
      /* ignore */
    }
  }

  /** Providers that can actually accept a change (credentials present). */
  usableProviders(): ProviderStatus[] {
    return this.state.providers.filter((p) => p.available && p.capabilities.changeRequests);
  }

  async refreshProviders() {
    try {
      const res = await fetch("/api/providers");
      const data = await res.json();
      this.set({ providers: data.providers ?? [] });
    } catch {
      /* ignore */
    }
  }

  async refreshRuntimes() {
    try {
      const res = await fetch("/api/runtimes");
      const data = await res.json();
      this.set({ runtimes: data.runtimes ?? [] });
    } catch {
      /* ignore */
    }
  }

  /** Archived workstreams are not in the snapshot; load them on demand. */
  async refreshArchived() {
    try {
      const res = await fetch("/api/workstreams?archived=1");
      const data = await res.json();
      this.set({ archived: data.workstreams ?? [], archivedLoaded: true });
    } catch {
      /* ignore */
    }
  }

  connect() {
    if (this.source) this.source.close();
    const source = new EventSource(`/api/stream?cursor=${this.state.cursor}`);
    this.source = source;
    this.set({ connection: "connecting" });

    source.onopen = () => {
      this.set({ connection: "live", error: null });
      void this.refreshHarnesses();
      void this.refreshProviders();
      void this.refreshArchived();
    };

    source.onerror = () => {
      this.set({ connection: "reconnecting" });
    };

    source.onmessage = (msg) => {
      let payload: any;
      try {
        payload = JSON.parse(msg.data);
      } catch {
        return;
      }
      if (payload.kind === "snapshot") this.applySnapshot(payload.snapshot);
      else if (payload.kind === "event") this.appendEvent(payload.event);
      else if (payload.kind === "workstream") this.upsertWorkstream(payload.workstream);
      else if (payload.kind === "runtime") {
        void this.refreshRuntimes();
        // A runtime re-registers when its harness set changes, so this is the
        // cheapest moment to re-read detection results.
        void this.refreshHarnesses();
      }
    };
  }

  disconnect() {
    this.source?.close();
    this.source = null;
  }
}

export const store = new Store();
