import type {
  HarnessView,
  ProviderStatus,
  ProjectView,
  RuntimeView,
  Snapshot,
  StoredEvent,
  WorkstreamView,
} from "@autopilot/contracts";
import { fetchWorkstreamEvents, WORKSTREAM_EVENTS_PAGE } from "./api";

/** Matches the client's event window: enough history, bounded memory. */
const MAX_EVENTS = 4000;

export type GroupKey = "needs_action" | "running" | "ready" | "queued" | "recent";

export interface UiState {
  ready: boolean;
  cursor: number;
  projects: ProjectView[];
  workstreams: WorkstreamView[];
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
  runtimes: [],
  harnesses: [],
  providers: [],
  events: [],
  connection: "connecting",
  selectedId: null,
  projectId: "all",
  mode: "focus",
  groups: { needs_action: true, running: true, ready: false, queued: false, recent: false },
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
  private hydrated = new Map<string, number | null>();
  private hydrating = new Map<string, Promise<void>>();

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
    return this.state.workstreams.find((w) => w.id === id) ?? null;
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
    const selectedId = stillSelected ? this.state.selectedId : (snapshot.workstreams[0]?.id ?? null);
    this.set({
      ready: true,
      cursor: Math.max(this.state.cursor, snapshot.cursor),
      projects: snapshot.projects,
      workstreams: snapshot.workstreams,
      runtimes: snapshot.runtimes,
      selectedId,
    });
    if (selectedId) void this.loadWorkstreamEvents(selectedId);
  }

  upsertWorkstream(ws: WorkstreamView) {
    const rest = this.state.workstreams.filter((w) => w.id !== ws.id);
    const workstreams = [ws, ...rest].sort((a, b) => (a.updatedAt < b.updatedAt ? 1 : -1));
    const selectedId = this.state.selectedId ?? ws.id;
    this.set({ workstreams, selectedId });
  }

  appendEvent(event: StoredEvent) {
    const last = this.state.events[this.state.events.length - 1];
    if (last && event.seq <= last.seq) {
      // Duplicate, or a hydration page raced the live stream: merge by seq.
      this.mergeEvents([event], event.seq);
      return;
    }

    let events = [...this.state.events, event];
    if (events.length > MAX_EVENTS) {
      const selectedId = this.state.selectedId;
      let drop = events.length - MAX_EVENTS;
      // Prefer dropping old events from other workstreams over the transcript
      // the user is currently reading.
      events = events.filter((candidate) => {
        if (drop > 0 && candidate.workstreamId !== selectedId) {
          drop -= 1;
          return false;
        }
        return true;
      });
      if (drop > 0) events = events.slice(drop);
    }
    this.set({ events, cursor: Math.max(this.state.cursor, event.seq) });
  }

  /** Merge a pre-sorted backlog in one update instead of one update per event. */
  private appendEvents(incoming: StoredEvent[]) {
    if (incoming.length === 0) return;
    const highest = incoming[incoming.length - 1]?.seq;
    this.mergeEvents(incoming, highest);
  }

  /**
   * Load one workstream's full history from the API.
   *
   * A fresh client starts its stream at cursor 0; the server replays that
   * backlog, but an existing session must not depend on where the global
   * cursor happens to be. Fetching the transcript explicitly means selecting a
   * session always shows the activity it had before the restart, and the live
   * stream keeps appending to it.
   */
  async loadWorkstreamEvents(workstreamId: string): Promise<void> {
    const loadedFirst = this.hydrated.get(workstreamId);
    if (this.hydrated.has(workstreamId)) {
      const local = this.state.events.filter((event) => event.workstreamId === workstreamId);
      // The window is bounded, so a previously loaded transcript can be
      // evicted while another workstream is selected. Reload it in that case
      // rather than showing a partial (or empty) activity feed.
      if (loadedFirst != null && local.some((event) => event.seq === loadedFirst)) return;
      if (loadedFirst == null && local.length > 0) return;
    }

    const inFlight = this.hydrating.get(workstreamId);
    if (inFlight) return inFlight;

    const load = (async () => {
      try {
        let after = 0;
        for (;;) {
          const page = await fetchWorkstreamEvents(workstreamId, after);
          if (page.length === 0) break;
          this.mergeEvents(page);
          const last = page[page.length - 1];
          if (!last || last.seq <= after) break;
          after = last.seq;
          if (page.length < WORKSTREAM_EVENTS_PAGE) break;
        }
        // Remember the oldest event actually retained, so an evicted window is
        // detected and reloaded instead of rendering a partial transcript.
        const retained = this.state.events.filter((event) => event.workstreamId === workstreamId);
        this.hydrated.set(workstreamId, retained[0]?.seq ?? null);
      } catch {
        // Leave the id unhydrated so selecting the session again retries.
      } finally {
        this.hydrating.delete(workstreamId);
      }
    })();

    this.hydrating.set(workstreamId, load);
    return load;
  }

  private mergeEvents(incoming: StoredEvent[], advanceCursorTo?: number) {
    const bySeq = new Map<number, StoredEvent>();
    for (const event of this.state.events) bySeq.set(event.seq, event);
    for (const event of incoming) bySeq.set(event.seq, event);
    let events = [...bySeq.values()].sort((a, b) => a.seq - b.seq);

    if (events.length > MAX_EVENTS) {
      // Keep the selected session's transcript intact and spend the remaining
      // window on the most recent events from other workstreams.
      const selectedId = this.state.selectedId;
      const pinned = selectedId
        ? events.filter((event) => event.workstreamId === selectedId).slice(-MAX_EVENTS)
        : [];
      const pinnedSeqs = new Set(pinned.map((event) => event.seq));
      const rest = events.filter((event) => !pinnedSeqs.has(event.seq));
      const room = Math.max(0, MAX_EVENTS - pinned.length);
      events = [...(room > 0 ? rest.slice(-room) : []), ...pinned].sort((a, b) => a.seq - b.seq);
    }

    const patch: Partial<UiState> = { events };
    // History loading must not move the stream cursor: events for one
    // workstream can be ahead of the global replay position.
    if (advanceCursorTo !== undefined) {
      patch.cursor = Math.max(this.state.cursor, advanceCursorTo);
    }
    this.set(patch);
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

  connect() {
    if (this.source) this.source.close();
    const source = new EventSource(`/api/stream?cursor=${this.state.cursor}`);
    this.source = source;
    this.set({ connection: "connecting" });

    // On a fresh page the server sends the whole history before the first
    // snapshot. Batch those events into one update; after the snapshot the
    // live stream appends one at a time.
    let backlog: StoredEvent[] | null = this.state.ready ? null : [];

    source.onopen = () => {
      this.set({ connection: "live", error: null });
      void this.refreshHarnesses();
      void this.refreshProviders();
      // Retry a history load that failed while the connection was down.
      const selectedId = this.state.selectedId;
      if (selectedId) void this.loadWorkstreamEvents(selectedId);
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
      if (payload.kind === "snapshot") {
        this.applySnapshot(payload.snapshot);
        if (backlog && backlog.length > 0) this.appendEvents(backlog);
        backlog = null;
      } else if (payload.kind === "event") {
        if (backlog) backlog.push(payload.event);
        else this.appendEvent(payload.event);
      } else if (payload.kind === "workstream") this.upsertWorkstream(payload.workstream);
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
