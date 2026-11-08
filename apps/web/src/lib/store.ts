import type {
  HarnessView,
  ProviderStatus,
  ProjectView,
  RuntimeView,
  Snapshot,
  StoredEvent,
  WorkstreamView,
} from "@autopilot/contracts";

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

  subscribe = (fn: Listener) => {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  };

  getSnapshot = () => this.state;

  set(patch: Partial<UiState>) {
    this.state = { ...this.state, ...patch };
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

  applySnapshot(snapshot: Snapshot) {
    const stillSelected = this.state.selectedId && snapshot.workstreams.some((w) => w.id === this.state.selectedId);
    this.set({
      ready: true,
      cursor: Math.max(this.state.cursor, snapshot.cursor),
      projects: snapshot.projects,
      workstreams: snapshot.workstreams,
      runtimes: snapshot.runtimes,
      selectedId: stillSelected ? this.state.selectedId : (snapshot.workstreams[0]?.id ?? null),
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
    const selectedId = this.state.selectedId ?? ws.id;
    this.set({ workstreams, archived: archivedRest, selectedId });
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
