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

export type GroupKey =
  | "needs_action"
  | "running"
  | "in_progress"
  | "backlog"
  | "ready"
  | "queued"
  | "recent"
  | "archived";

/**
 * Project tab filters are view preferences, not domain state: they live in the
 * browser so two people (or two windows) can focus on different organisations
 * without changing the install.
 */
export interface ProjectFilters {
  /** Empty means every organisation. Multiple selections are the point. */
  organizations: string[];
  /** Projects with open Conductor workspaces or in-flight Autopilot work. */
  activeOnly: boolean;
  query: string;
}

export const DEFAULT_PROJECT_FILTERS: ProjectFilters = {
  organizations: [],
  activeOnly: false,
  query: "",
};

const FILTER_STORAGE_KEY = "autopilot.project-filters.v1";

function loadProjectFilters(): ProjectFilters {
  try {
    const raw = localStorage.getItem(FILTER_STORAGE_KEY);
    if (!raw) return DEFAULT_PROJECT_FILTERS;
    const parsed = JSON.parse(raw) as Partial<ProjectFilters>;
    return {
      organizations: Array.isArray(parsed.organizations) ? parsed.organizations.map(String) : [],
      activeOnly: parsed.activeOnly === true,
      query: typeof parsed.query === "string" ? parsed.query : "",
    };
  } catch {
    return DEFAULT_PROJECT_FILTERS;
  }
}

function saveProjectFilters(filters: ProjectFilters) {
  try {
    localStorage.setItem(FILTER_STORAGE_KEY, JSON.stringify(filters));
  } catch {
    /* private mode / quota: filters still work for this session */
  }
}

/** The UI never invents a second definition of "active"; the server computes it. */
export function filterProjects(
  projects: ProjectView[],
  filters: ProjectFilters,
  workstreams: WorkstreamView[],
): ProjectView[] {
  const query = filters.query.trim().toLowerCase();
  const selectedOrgs = new Set(filters.organizations);
  const knownOrgs = new Set(projects.map((project) => project.organization ?? "Local"));
  // An organisation that disappeared from the catalog (e.g. a project was
  // removed) must not silently hide every tab.
  const orgFilterActive = filters.organizations.some((org) => knownOrgs.has(org));

  return projects.filter((project) => {
    if (filters.activeOnly) {
      const activeWorkstream = workstreams.some(
        (workstream) =>
          workstream.projectId === project.id &&
          ["queued", "in_progress", "running", "needs_action", "ready_for_review", "ready_to_merge"].includes(workstream.status),
      );
      if (!project.active && !activeWorkstream) return false;
    }
    if (orgFilterActive && !selectedOrgs.has(project.organization ?? "Local")) return false;
    if (query) {
      const haystack = `${project.name} ${project.organization ?? "Local"} ${project.slug}`.toLowerCase();
      if (!haystack.includes(query)) return false;
    }
    return true;
  });
}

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
  connection: "connecting" | "live" | "reconnecting";
  selectedId: string | null;
  projectId: string | "all";
  projectFilters: ProjectFilters;
  mode: "focus" | "monitor";
  groups: Record<GroupKey, boolean>;
  /** Harness section is pinned to the bottom of the sidebar and starts closed. */
  harnessesOpen: boolean;
  paletteOpen: boolean;
  sidebarCollapsed: boolean;
  /** Persisted desktop layout widths, in CSS pixels. */
  sidebarWidth: number;
  listWidth: number;
  composerOpen: boolean;
  importOpen: boolean;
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
  connection: "connecting",
  selectedId: null,
  projectId: "all",
  projectFilters: loadProjectFilters(),
  mode: "focus",
  groups: {
    needs_action: true,
    running: true,
    in_progress: true,
    backlog: true,
    ready: false,
    queued: false,
    recent: false,
    archived: false,
  },
  harnessesOpen: false,
  paletteOpen: false,
  sidebarCollapsed: false,
  ...loadPaneLayout(),
  composerOpen: false,
  importOpen: false,
  harnessOpen: null,
  error: null,
  banner: null,
};

type Listener = () => void;

const MAX_EVENTS = 4000;

/**
 * Events live in their own subscription.
 *
 * The activity timeline is the only consumer, and a running agent can emit
 * many events per second. Keeping them out of `UiState` means a new event
 * re-renders the timeline instead of the whole workbench (sidebar, lists,
 * toolbar and all).
 */
class EventLog {
  private events: StoredEvent[] = [];
  private listeners = new Set<Listener>();
  private lastSeq = 0;

  subscribe = (fn: Listener) => {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  };

  getSnapshot = () => this.events;

  append(event: StoredEvent): boolean {
    // SSE replays are seq-ordered; an old seq is a duplicate from a reconnect.
    if (event.seq <= this.lastSeq) return false;
    this.lastSeq = event.seq;
    this.events = [...this.events, event];
    if (this.events.length > MAX_EVENTS) this.events = this.events.slice(-MAX_EVENTS);
    for (const fn of this.listeners) fn();
    return true;
  }

  cursor = () => this.lastSeq;

  /**
   * Jump the replay cursor to a snapshot's watermark without inventing an
   * event. The stream then starts at exactly the snapshot's horizon instead of
   * replaying every event since seq 0 on a cold start.
   */
  advanceCursor(seq: number) {
    if (seq <= this.lastSeq) return;
    this.lastSeq = seq;
    for (const fn of this.listeners) fn();
  }
}

export const eventLog = new EventLog();

/** Adapters this machine can drive right now: detected, healthy, and implemented. */
export function readyHarnesses(state: UiState): Array<HarnessView & { adapter: string }> {
  return state.harnesses.filter((h) => h.status === "ready" && h.adapter) as Array<
    HarnessView & { adapter: string }
  >;
}

function scheduleFrame(fn: () => void): void {
  // Coalesce bursts of store updates (SSE events often arrive several per
  // frame) into one React render. Fall back to a task in non-DOM contexts.
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(fn);
  else setTimeout(fn, 0);
}

export class Store {
  state: UiState = initial;
  private listeners = new Set<Listener>();
  private source: EventSource | null = null;
  /**
   * A native notification can be clicked before the first snapshot arrives.
   * Remember the request until the workstream exists instead of letting the
   * snapshot's default selection overwrite it.
   */
  private pendingFocusId: string | null = null;
  private notifyScheduled = false;
  /** Invalidates an in-flight snapshot bootstrap when the stream is replaced. */
  private connectGeneration = 0;

  subscribe = (fn: Listener) => {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  };

  getSnapshot = () => this.state;

  private scheduleNotify() {
    if (this.notifyScheduled) return;
    this.notifyScheduled = true;
    scheduleFrame(() => {
      this.notifyScheduled = false;
      for (const fn of this.listeners) fn();
    });
  }

  set(patch: Partial<UiState>) {
    // Local UI updates (typing a filter, opening a panel) should not cause a
    // render when nothing actually changed.
    const previous = this.state;
    let changed = false;
    for (const key of Object.keys(patch) as Array<keyof UiState>) {
      if (!Object.is(previous[key], patch[key])) {
        changed = true;
        break;
      }
    }
    if (!changed) return;

    const next = { ...previous, ...patch };
    this.state = next;
    // Widths change continuously while dragging; storing the two numbers is
    // cheap and means a reload or a second window keeps the same layout.
    if (next.sidebarWidth !== previous.sidebarWidth || next.listWidth !== previous.listWidth) {
      savePaneLayout({ sidebarWidth: next.sidebarWidth, listWidth: next.listWidth });
    }
    this.scheduleNotify();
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

  /** Projects whose tabs pass the active organisation/search/activity filters. */
  visibleProjects(): ProjectView[] {
    return filterProjects(this.state.projects, this.state.projectFilters, this.state.workstreams);
  }

  visibleWorkstreams(): WorkstreamView[] {
    const { projectId } = this.state;
    const visibleIds = new Set(this.visibleProjects().map((project) => project.id));
    const allVisible = this.state.workstreams.filter((workstream) => visibleIds.has(workstream.projectId));
    return projectId === "all" ? allVisible : allVisible.filter((w) => w.projectId === projectId);
  }

  setProjectFilters(patch: Partial<ProjectFilters>) {
    const next: ProjectFilters = {
      ...this.state.projectFilters,
      ...patch,
      organizations:
        patch.organizations !== undefined ? [...new Set(patch.organizations)] : this.state.projectFilters.organizations,
    };
    saveProjectFilters(next);
    const visible = filterProjects(this.state.projects, next, this.state.workstreams);
    const projectStillVisible =
      this.state.projectId === "all" || visible.some((project) => project.id === this.state.projectId);
    this.set({
      projectFilters: next,
      projectId: projectStillVisible ? this.state.projectId : "all",
    });
  }

  toggleOrganization(organization: string) {
    const current = this.state.projectFilters.organizations;
    this.setProjectFilters({
      organizations: current.includes(organization)
        ? current.filter((org) => org !== organization)
        : [...current, organization],
    });
  }

  clearProjectFilters() {
    this.setProjectFilters(DEFAULT_PROJECT_FILTERS);
  }

  /**
   * Move a project in the persisted tab order.
   *
   * `targetId` is the visible tab the pointer was released on. The rest of the
   * projects stay in their existing relative order, so a filtered view cannot
   * scramble tabs that are currently hidden.
   */
  reorderProject(sourceId: string, targetId: string | null, after: boolean) {
    const ids = this.state.projects.map((project) => project.id);
    if (!ids.includes(sourceId) || sourceId === targetId) return;

    const next = ids.filter((id) => id !== sourceId);
    const targetIndex = targetId ? next.indexOf(targetId) : -1;
    if (targetIndex < 0) next.push(sourceId);
    else next.splice(after ? targetIndex + 1 : targetIndex, 0, sourceId);

    const byId = new Map(this.state.projects.map((project) => [project.id, project]));
    const projects = next
      .map((id, index) => {
        const project = byId.get(id);
        return project ? { ...project, sortOrder: index } : null;
      })
      .filter((project): project is ProjectView => project !== null);
    this.set({ projects });

    void fetch("/api/commands", {
      method: "POST",
      headers: { "content-type": "application/json", "x-idempotency-key": crypto.randomUUID() },
      body: JSON.stringify({ type: "project.reorder", payload: { projectIds: next } }),
    })
      .then(async (res) => {
        const body = await res.json().catch(() => null);
        if (!res.ok || !body?.ok) {
          await this.refreshSnapshot();
          return;
        }
        if (Array.isArray(body.result?.projects)) this.set({ projects: body.result.projects });
      })
      .catch(() => void this.refreshSnapshot());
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

  async refreshSnapshot() {
    try {
      const res = await fetch("/api/snapshot");
      if (!res.ok) return;
      const snapshot = (await res.json()) as Snapshot;
      this.applySnapshot(snapshot);
    } catch {
      /* the SSE reconnect will retry */
    }
  }

  applySnapshot(snapshot: Snapshot) {
    const pending = this.pendingFocusId
      ? snapshot.workstreams.find((w) => w.id === this.pendingFocusId)
      : null;
    if (pending) this.pendingFocusId = null;
    const filters = this.state.projectFilters;
    const visible = filterProjects(snapshot.projects, filters, snapshot.workstreams);
    const projectStillVisible =
      this.state.projectId === "all" || visible.some((project) => project.id === this.state.projectId);
    const stillSelected =
      !pending && this.state.selectedId && snapshot.workstreams.some((w) => w.id === this.state.selectedId);
    this.set({
      ready: true,
      cursor: Math.max(this.state.cursor, snapshot.cursor),
      projects: snapshot.projects,
      workstreams: snapshot.workstreams,
      runtimes: snapshot.runtimes,
      projectId: pending
        ? pending.projectId
        : projectStillVisible
          ? this.state.projectId
          : "all",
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
    if (!eventLog.append(event)) return;
    // Cursor is status-bar information, not a reason to re-render the shell.
    // Update it in place; the next scheduled render (or the timeline) shows it.
    if (event.seq > this.state.cursor) this.state = { ...this.state, cursor: event.seq };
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

  async connect() {
    const generation = ++this.connectGeneration;
    this.source?.close();
    this.source = null;
    this.set({ connection: "connecting" });

    // Read the snapshot before opening the stream. On a cold start the cursor
    // is 0, and asking the stream to replay from there downloads the entire
    // event log (tens of thousands of events) only for the bounded live tail to
    // throw most of it away. The snapshot tells us where "now" is, so the
    // stream can resume from that horizon and every event after it is live.
    let cursor = this.state.cursor;
    try {
      const res = await fetch("/api/snapshot");
      if (generation !== this.connectGeneration) return;
      if (res.ok) {
        const snapshot = (await res.json()) as Snapshot;
        if (generation !== this.connectGeneration) return;
        this.applySnapshot(snapshot);
        eventLog.advanceCursor(snapshot.cursor);
        cursor = Math.max(cursor, this.state.cursor);
      }
    } catch {
      // Keep the old fallback: replay from the cursor already held (0 on a
      // genuinely fresh start) so a failed snapshot still produces a stream.
    }
    if (generation !== this.connectGeneration) return;

    const source = new EventSource(`/api/stream?cursor=${cursor}`);
    this.source = source;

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
    this.connectGeneration++;
    this.source?.close();
    this.source = null;
  }
}

export const store = new Store();
