import type {
  AttentionItem,
  ChatRef,
  ChatStoredEvent,
  HarnessView,
  NoteCaptureView,
  ProjectStage,
  ProjectTaskStatus,
  ProjectTaskSummary,
  ProjectTaskView,
  ProviderStatus,
  ProjectView,
  RuntimeView,
  Snapshot,
  StoredEvent,
  WorkstreamView,
} from "@autopilot/contracts";
import { PROJECT_TASK_STATUSES, reorderProjectTaskIds } from "@autopilot/contracts";
import { postCommand } from "./api";
import { loadPaneLayout, savePaneLayout } from "./paneLayout";

export type GroupKey =
  | "needs_action"
  | "running"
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

/**
 * The board's scoped views.
 *
 * All three are cuts of the same columns and the same task read model; they
 * are not separate boards. "Ready" reuses the derived design block instead of
 * introducing a second blocked flag.
 */
export type BoardScope = "all" | "mine" | "ready";

export const BOARD_SCOPES: BoardScope[] = ["all", "mine", "ready"];

export const BOARD_SCOPE_LABELS: Record<BoardScope, string> = {
  all: "Everyone",
  mine: "My work",
  ready: "Ready to pick up",
};

/**
 * The local viewer's identity.
 *
 * This install has no authentication, so "me" is a browser preference like
 * the filters. It is matched against the ticket's provider-neutral assignee:
 * a tracker id or email wins over the display name.
 */
export interface BoardViewer {
  /** Optional tracker user id, matching `ProjectTaskAssignee.id`. */
  id: string | null;
  name: string;
  email: string | null;
}

/**
 * The board is a portfolio view: choosing several projects (or none, for all)
 * is the primary filter. It is a browser preference like the tab filter, not
 * domain state.
 */
export interface BoardFilters {
  /** Empty means every project. */
  projectIds: string[];
  query: string;
  /**
   * Reveal feature tickets whose linked design is not approved yet. Off by
   * default so the board shows only work that can actually start; the choice
   * is a browser preference and survives a reload with the other filters.
   */
  showDesignBlocked: boolean;
  /**
   * Reveal external tickets the viewer has ignored. Off by default, like the
   * design-blocked filter; the choice is a browser preference and survives a
   * reload with the other filters.
   */
  showIgnored: boolean;
  /** Which scoped view is active. Persisted with the other filters. */
  scope: BoardScope;
  /** Who "me" is for the My work scope. Null means not configured yet. */
  viewer: BoardViewer | null;
}

export const DEFAULT_BOARD_FILTERS: BoardFilters = {
  projectIds: [],
  query: "",
  showDesignBlocked: false,
  showIgnored: false,
  scope: "all",
  viewer: null,
};

export const BOARD_FILTER_STORAGE_KEY = "autopilot.board-filters.v1";

function normalizeViewer(value: unknown): BoardViewer | null {
  if (!value || typeof value !== "object") return null;
  const parsed = value as Partial<BoardViewer>;
  const name = typeof parsed.name === "string" ? parsed.name.trim() : "";
  if (!name) return null;
  return {
    id: typeof parsed.id === "string" && parsed.id.trim() ? parsed.id.trim() : null,
    name,
    email: typeof parsed.email === "string" && parsed.email.trim() ? parsed.email.trim() : null,
  };
}

export function loadBoardFilters(): BoardFilters {
  try {
    const raw = localStorage.getItem(BOARD_FILTER_STORAGE_KEY);
    if (!raw) return DEFAULT_BOARD_FILTERS;
    const parsed = JSON.parse(raw) as Partial<BoardFilters>;
    return {
      projectIds: Array.isArray(parsed.projectIds) ? [...new Set(parsed.projectIds.map(String))] : [],
      query: typeof parsed.query === "string" ? parsed.query : "",
      showDesignBlocked: parsed.showDesignBlocked === true,
      showIgnored: parsed.showIgnored === true,
      scope: BOARD_SCOPES.includes(parsed.scope as BoardScope) ? (parsed.scope as BoardScope) : "all",
      viewer: normalizeViewer(parsed.viewer),
    };
  } catch {
    return DEFAULT_BOARD_FILTERS;
  }
}

function saveBoardFilters(filters: BoardFilters) {
  try {
    localStorage.setItem(BOARD_FILTER_STORAGE_KEY, JSON.stringify(filters));
  } catch {
    /* filters still work for this session */
  }
}

const STATUS_RANK = new Map<string, number>(PROJECT_TASK_STATUSES.map((status, index) => [status, index]));

function sortProjectTasks(tasks: ProjectTaskSummary[]): ProjectTaskSummary[] {
  return [...tasks].sort((a, b) => {
    const byStatus = (STATUS_RANK.get(a.status) ?? 0) - (STATUS_RANK.get(b.status) ?? 0);
    if (byStatus !== 0) return byStatus;
    if (a.sortOrder !== b.sortOrder) return a.sortOrder - b.sortOrder;
    return a.createdAt.localeCompare(b.createdAt);
  });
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
          ["queued", "running", "needs_action", "ready_for_review", "ready_to_merge"].includes(workstream.status),
      );
      if (!project.active && !activeWorkstream) return false;
    }
    if (orgFilterActive && !selectedOrgs.has(project.organization ?? "Local")) return false;
    if (query) {
      const repositories = (project.repositories ?? []).map((repo) => repo.name).join(" ");
      const haystack = `${project.name} ${project.organization ?? "Local"} ${project.slug} ${repositories}`.toLowerCase();
      if (!haystack.includes(query)) return false;
    }
    return true;
  });
}

/**
 * Whether a ticket belongs to the local viewer.
 *
 * A provider id is authoritative when both sides have one. Otherwise email,
 * then the display name, is the best the provider-neutral assignee offers.
 */
export function taskAssignedTo(task: ProjectTaskSummary, viewer: BoardViewer | null | undefined): boolean {
  if (!viewer || !viewer.name.trim() || !task.assignee) return false;
  const { assignee } = task;
  if (viewer.id && assignee.id) return viewer.id === assignee.id;
  if (viewer.email && assignee.email) {
    return viewer.email.trim().toLowerCase() === assignee.email.trim().toLowerCase();
  }
  return viewer.name.trim().toLowerCase() === assignee.name.trim().toLowerCase();
}

/**
 * A ticket is already running when any workstream is queued/in progress or the
 * card itself sits in the In Progress column. Both are read-model state, so the
 * scope never has to infer activity from a local action.
 */
export function isTaskRunning(task: ProjectTaskSummary): boolean {
  return task.status === "in_progress" || task.progress.running > 0;
}

/**
 * Ready to pick up means nobody owns it, no unapproved design blocks it, and no
 * work has started. Backlog and Planned are the pick-up-able columns; In
 * Review/Done need a human decision and Cancelled is no longer work.
 *
 * `designBlock` is the same derived value the blocked-by-design filter uses,
 * so the two rules cannot disagree.
 */
export function isTaskReadyToPickUp(task: ProjectTaskSummary): boolean {
  if (task.assignee) return false;
  if (task.designBlock) return false;
  if (isTaskRunning(task)) return false;
  return task.status === "backlog" || task.status === "planned";
}

/** Apply the active scoped view to an already project/text filtered list. */
export function applyBoardScope(tasks: ProjectTaskSummary[], filters: BoardFilters): ProjectTaskSummary[] {
  const scope = filters.scope ?? "all";
  if (scope === "mine") {
    const viewer = filters.viewer ?? null;
    if (!viewer) return [];
    return tasks.filter((task) => taskAssignedTo(task, viewer));
  }
  if (scope === "ready") return tasks.filter(isTaskReadyToPickUp);
  return tasks;
}

/**
 * Ignore is only meaningful for work that came from outside Autopilot.
 *
 * A ticket created on the board has no external origin to set aside, so it
 * never offers the action and the filter never hides it this way.
 */
export function isTaskIgnorable(task: ProjectTaskSummary): boolean {
  return Boolean(task.externalSource);
}

/** An ignored external ticket is hidden unless the viewer reveals ignored work. */
export function isTaskHiddenAsIgnored(
  task: ProjectTaskSummary,
  filters: Pick<BoardFilters, "showIgnored">,
): boolean {
  return !filters.showIgnored && task.ignored === true && isTaskIgnorable(task);
}

/**
 * Board filtering is a pure function over the read model.
 *
 * The board component uses it directly instead of reaching into the store, so
 * an SSR render (or a second window with different filters) never depends on
 * whichever filters the singleton happens to hold. Design-blocked features and
 * ignored external tickets are filtered here too, so the full board and the
 * compact context pane agree. The scope is applied last: it composes with the
 * project, text, design and ignored filters instead of replacing them.
 */
export function filterProjectTasks(
  tasks: ProjectTaskSummary[],
  projects: ProjectView[],
  filters: BoardFilters,
): ProjectTaskSummary[] {
  // A project removed from the catalog must not leave the board blank.
  const known = new Set(projects.map((project) => project.id));
  const selected = new Set(filters.projectIds.filter((id) => known.has(id)));
  const needle = filters.query.trim().toLowerCase();
  const projectName = (id: string) => projects.find((project) => project.id === id)?.name ?? "";

  return applyBoardScope(
    tasks.filter((task) => {
      if (selected.size > 0 && !selected.has(task.projectId)) return false;
      if (!filters.showDesignBlocked && task.designBlock) return false;
      if (isTaskHiddenAsIgnored(task, filters)) return false;
      if (!needle) return true;
      // The objective is not part of the board payload; search covers what is here.
      return `${task.title} ${task.kind} ${projectName(task.projectId)} ${task.designForTaskTitle ?? ""} ${task.workstreams
        .map((ws) => ws.title)
        .join(" ")}`
        .toLowerCase()
        .includes(needle);
    }),
    filters,
  );
}

const DESIGN_SELECTION_KEY = "autopilot.design-selection.v1";

/**
 * The design harness/model is an explicit choice for the next turn. Keeping it
 * in the browser means a reload does not quietly reset the run to a default;
 * the server still validates it against the live catalog when it starts.
 */
function loadDesignSelection(): { designHarness: string; designModel: string } {
  try {
    const raw = localStorage.getItem(DESIGN_SELECTION_KEY);
    if (!raw) return { designHarness: "", designModel: "" };
    const parsed = JSON.parse(raw) as { harness?: unknown; model?: unknown };
    return {
      designHarness: typeof parsed.harness === "string" ? parsed.harness : "",
      designModel: typeof parsed.model === "string" ? parsed.model : "",
    };
  } catch {
    return { designHarness: "", designModel: "" };
  }
}

function saveDesignSelection(harness: string | undefined, model: string | undefined): void {
  try {
    localStorage.setItem(DESIGN_SELECTION_KEY, JSON.stringify({ harness: harness ?? "", model: model ?? "" }));
  } catch {
    /* local preference only */
  }
}

export interface UiState {
  ready: boolean;
  cursor: number;
  projects: ProjectView[];
  workstreams: WorkstreamView[];
  archived: WorkstreamView[];
  archivedLoaded: boolean;
  /** Control-plane planning tasks, read when the board is opened. */
  projectTasks: ProjectTaskSummary[];
  /** Full tasks, fetched when one is opened (the list omits the objective). */
  projectTasksFull?: Record<string, ProjectTaskView>;
  projectTasksLoaded: boolean;
  runtimes: RuntimeView[];
  harnesses: HarnessView[];
  providers: ProviderStatus[];
  connection: "connecting" | "live" | "reconnecting";
  /** Last main-thread stall seen by the frame monitor, for diagnosis. */
  uiStall?: { ms: number; view: string; at: number } | null;
  /** Engineering, Design, Planning, or the portfolio of projects. */
  view: "workspace" | "design" | "board" | "projects";
  designTaskId?: string | null;
  designNew?: boolean;
  designVersion?: number;
  /** Conversation vs. reviewed-output history in the design studio. */
  designTab?: "conversation" | "history";
  /** Harness and model chosen for the next design agent turn. */
  designHarness?: string;
  designModel?: string;
  planningVersion?: number;
  /** Bumped when a note mutation lands, so other windows refresh the list. */
  notesVersion?: number;
  /** Recent globally captured notes; the intake/routing tray reads this. */
  noteCaptures: NoteCaptureView[];
  noteCapturesLoaded: boolean;
  /** The global quick-capture panel is open. */
  captureOpen: boolean;
  /** The dedicated modal for notes whose destination is unresolved. */
  captureResolveOpen: boolean;
  /** A filed capture to surface as a transient toast, on any screen. */
  captureNotice: NoteCaptureView | null;
  /** The Planning tab selected from inside the workspace or a ticket backlink. */
  planningTab?: "conversation" | "decisions" | "history" | "breakouts" | "notes";
  /** Note selected by a ticket's From note backlink. */
  planningNoteId?: string | null;
  selectedId: string | null;
  projectId: string | "all";
  projectFilters: ProjectFilters;
  boardFilters: BoardFilters;
  /** Project opened from the portfolio; null shows every project. */
  projectDetailId?: string | null;
  /** Section to open when the project detail route mounts. */
  projectDetailTab?: "overview" | "design" | "repositories" | "harnesses" | "integrations" | "rules" | "skills";
  projectQuery?: string;
  projectStage?: ProjectStage | "all";
  groups: Record<GroupKey, boolean>;
  /** Harness section is pinned to the bottom of the sidebar and starts closed. */
  harnessesOpen: boolean;
  paletteOpen: boolean;
  sidebarCollapsed: boolean;
  /** Persisted desktop layout widths, in CSS pixels. */
  sidebarWidth: number;
  composerOpen: boolean;
  /** Planning task a worker is being spawned from, if any. */
  composerTaskId: string | null;
  /** Planning task opened as a full page; null shows the board. */
  projectTaskDetailId: string | null;
  /** Planning task editor, or null when the board dialog is closed. */
  projectTaskEditId: string | null;
  /** The "new planning task" dialog. */
  projectTaskNew: boolean;
  /** Column the new-task dialog was opened from. */
  projectTaskNewStatus: ProjectTaskStatus;
  importOpen: boolean;
  /** New-project dialog, or the project being managed. */
  projectDialogOpen?: boolean;
  projectManageId?: string | null;
  /** Harness id whose settings panel is open. */
  harnessOpen: string | null;
  error: string | null;
  banner: string | null;
  /** A board operation that failed and was rolled back; shown on the board. */
  boardError: string | null;
}

const initial: UiState = {
  ready: false,
  cursor: 0,
  projects: [],
  workstreams: [],
  archived: [],
  archivedLoaded: false,
  projectTasks: [],
  projectTasksFull: {},
  projectTasksLoaded: false,
  runtimes: [],
  harnesses: [],
  providers: [],
  connection: "connecting",
  view: "workspace",
  designTab: "conversation",
  notesVersion: 0,
  noteCaptures: [],
  noteCapturesLoaded: false,
  captureOpen: false,
  captureResolveOpen: false,
  captureNotice: null,
  planningTab: "conversation",
  planningNoteId: null,
  ...loadDesignSelection(),
  selectedId: null,
  projectId: "all",
  projectFilters: loadProjectFilters(),
  boardFilters: loadBoardFilters(),
  projectDetailId: null,
  projectDetailTab: "overview",
  projectQuery: "",
  projectStage: "all",
  groups: {
    needs_action: true,
    running: true,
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
  composerTaskId: null,
  projectTaskDetailId: null,
  projectTaskEditId: null,
  projectTaskNew: false,
  projectTaskNewStatus: "backlog",
  importOpen: false,
  projectDialogOpen: false,
  projectManageId: null,
  harnessOpen: null,
  error: null,
  banner: null,
  boardError: null,
};

type Listener = () => void;

/**
 * The live tail keeps the newest events, bounded by both count and bytes.
 *
 * A count cap alone assumes every event weighs the same, which agent output
 * does not: one tool result can be larger than thousands of status events. The
 * byte budget is what actually bounds the renderer's retained data, and it also
 * bounds how much JSON the main thread has to copy and parse after a burst.
 */
export const MAX_LIVE_EVENTS = 4000;
export const MAX_LIVE_EVENT_BYTES = 8 * 1024 * 1024;

/** Approximate retained size of an event. UTF-16 code units, which is what V8 holds. */
export function eventByteSize(event: StoredEvent): number {
  // String fields are the bulk of an event and already available, so measuring
  // them directly avoids rebuilding a second JSON copy of a large tool result.
  let size = 128 + event.type.length + event.actorId.length + event.createdAt.length;
  const values = Object.values(event.payload ?? {});
  for (const value of values) {
    if (typeof value === "string") size += value.length;
    else if (typeof value === "number" || typeof value === "boolean") size += 8;
    else if (value !== null && typeof value === "object") {
      try {
        size += JSON.stringify(value).length;
      } catch {
        // A cyclic payload cannot come from JSON, but it must not break the stream.
      }
    }
  }
  return size;
}

/**
 * Events live in their own subscription.
 *
 * The activity timeline is the only consumer, and a running agent can emit
 * many events per second. Keeping them out of `UiState` means a new event
 * re-renders the timeline instead of the whole workbench (sidebar, lists,
 * toolbar and all).
 */
export class EventLog {
  private events: StoredEvent[] = [];
  private sizes: number[] = [];
  private bytes = 0;
  private listeners = new Set<Listener>();
  private lastSeq = 0;

  subscribe = (fn: Listener) => {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  };

  getSnapshot = () => this.events;

  /** Diagnostics: how much the live tail currently retains. */
  stats = () => ({ events: this.events.length, bytes: this.bytes });

  private notifyScheduled = false;

  append(event: StoredEvent): boolean {
    // SSE replays are seq-ordered; an old seq is a duplicate from a reconnect.
    if (event.seq <= this.lastSeq) return false;
    this.lastSeq = event.seq;
    const size = eventByteSize(event);
    this.events = [...this.events, event];
    this.sizes = [...this.sizes, size];
    this.bytes += size;

    let drop = 0;
    let droppedBytes = 0;
    while (
      this.events.length - drop > MAX_LIVE_EVENTS ||
      (this.bytes - droppedBytes > MAX_LIVE_EVENT_BYTES && this.events.length - drop > 1)
    ) {
      droppedBytes += this.sizes[drop] ?? 0;
      drop += 1;
    }
    if (drop > 0) {
      this.events = this.events.slice(drop);
      this.sizes = this.sizes.slice(drop);
      this.bytes -= droppedBytes;
    }

    // A streaming run emits many events per frame; notify once per frame so the
    // timeline re-renders at display rate instead of once per event.
    if (this.notifyScheduled) return true;
    this.notifyScheduled = true;
    scheduleFrame(() => {
      this.notifyScheduled = false;
      for (const fn of this.listeners) fn();
    });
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

/**
 * Full planning tasks are fetched one at a time and carry their objective,
 * which can be much larger than the card summary. Cache only a small window:
 * opening an old task should not keep every task's body alive for the session.
 */
export const MAX_CACHED_PROJECT_TASKS = 20;

export function cacheProjectTask(
  current: Record<string, ProjectTaskView> | undefined,
  id: string,
  task: ProjectTaskView,
  max = MAX_CACHED_PROJECT_TASKS,
): Record<string, ProjectTaskView> {
  const { [id]: _previous, ...rest } = current ?? {};
  // Newest first, so the keys beyond the limit are the oldest entries.
  const next: Record<string, ProjectTaskView> = { [id]: task, ...rest };
  for (const key of Object.keys(next).slice(Math.max(0, max))) delete next[key];
  return next;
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
  /** Coalesces the workstream updates a running agent produces into one board read. */
  private boardRefreshTimer: ReturnType<typeof setTimeout> | null = null;

  subscribe = (fn: Listener) => {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  };

  private chatListeners = new Map<string, Set<(event: ChatStoredEvent) => void>>();

  /** Rows of one non-workstream chat as `/api/stream` delivers them (`kind: "chat"`). */
  subscribeChat = (ref: ChatRef, fn: (event: ChatStoredEvent) => void) => {
    const key = `${ref.surface}:${ref.id}`;
    let set = this.chatListeners.get(key);
    if (!set) this.chatListeners.set(key, (set = new Set()));
    set.add(fn);
    return () => {
      set.delete(fn);
      if (set.size === 0) this.chatListeners.delete(key);
    };
  };

  emitChat(message: { surface?: string; id?: string; event?: ChatStoredEvent }) {
    if (!message.event) return;
    const set = this.chatListeners.get(`${message.surface}:${message.id}`);
    if (set) for (const fn of [...set]) fn(message.event);
  }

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
    // Widths change continuously while dragging; storing the number is cheap
    // and means a reload or a second window keeps the same layout.
    if (next.sidebarWidth !== previous.sidebarWidth) {
      savePaneLayout({ sidebarWidth: next.sidebarWidth });
    }
    if (next.designHarness !== previous.designHarness || next.designModel !== previous.designModel) {
      saveDesignSelection(next.designHarness, next.designModel);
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

  projectTask(id: string | null) {
    if (!id) return null;
    return this.state.projectTasks.find((task) => task.id === id) ?? null;
  }

  /**
   * Read one task in full. The board only carries what a card renders, so the
   * objective and anything else the detail view shows arrives here when a task
   * is opened — not with every card.
   */
  async loadProjectTask(id: string): Promise<ProjectTaskView | null> {
    const cached = this.state.projectTasksFull?.[id];
    if (cached) return cached;
    try {
      const res = await fetch(`/api/project-tasks/${id}`);
      if (!res.ok) return null;
      const data = await res.json();
      const task = data.task as ProjectTaskView | undefined;
      if (!task) return null;
      this.set({ projectTasksFull: cacheProjectTask(this.state.projectTasksFull, id, task) });
      return task;
    } catch {
      return null;
    }
  }

  /** Drop a cached full task after an edit so the detail view reloads it. */
  invalidateProjectTask(id: string): void {
    const { [id]: _removed, ...rest } = this.state.projectTasksFull ?? {};
    this.set({ projectTasksFull: rest });
  }

  /**
   * Ignore or restore an imported ticket.
   *
   * Ignoring is display state, so the board is re-read rather than patched in
   * place: the same read model drives the hidden count, the marker and the
   * restore action. A rejected command leaves the current view alone and
   * explains why on the board.
   */
  async setProjectTaskIgnored(
    taskId: string,
    ignored: boolean,
  ): Promise<{ ok: boolean; error?: string }> {
    try {
      const res = await postCommand("projectTask.ignore", { taskId, ignored });
      if (!res.ok) {
        this.set({ boardError: res.error ?? "Could not change whether this ticket is ignored." });
        return { ok: false, error: res.error };
      }
      this.set({ boardError: null });
      await this.refreshProjectTasks();
      return { ok: true };
    } catch {
      const message = "Could not reach the server to change whether this ticket is ignored.";
      this.set({ boardError: message });
      return { ok: false, error: message };
    }
  }

  /**
   * Open a planning task on its own page rather than in a modal.
   *
   * The board and the project portfolio share this entry point so both paths
   * land on the same surface. Planning tasks are read lazily; opening a deep
   * link before the board has loaded must still fetch the task.
   */
  openProjectTask(id: string) {
    if (this.projectTask(id)?.kind === "design") { this.openDesignTask(id); return; }
    this.set({
      view: "board",
      projectTaskDetailId: id,
      projectTaskEditId: null,
      projectTaskNew: false,
    });
    // Always re-read: the task may have been created in another window since
    // the board was loaded, and the detail page is addressed by id.
    void this.refreshProjectTasks();
  }

  openDesignTask(id: string) {
    const task = this.projectTask(id);
    this.set({ view: "design", designTaskId: id, projectTaskDetailId: null,
      projectTaskEditId: null, projectTaskNew: false, designTab: "conversation",
      ...(task && this.state.projectId !== "all" ? { projectId: task.projectId } : {}),
    });
    void this.refreshProjectTasks();
    void this.loadProjectTask(id);
  }

  closeProjectTask() {
    this.set({ projectTaskDetailId: null, projectTaskEditId: null, projectTaskNew: false });
  }

  /**
   * Open one rough note from a ticket's origin link.
   *
   * Set the project, Planning tab and note selection before clearing the task
   * page: the detail page unmounts in the same update, so navigation state must
   * live in the shared store rather than in component locals.
   */
  openNote(projectId: string, noteId: string) {
    this.set({
      view: "board",
      projectId,
      projectDetailId: null,
      projectTaskDetailId: null,
      projectTaskEditId: null,
      projectTaskNew: false,
      planningTab: "notes",
      planningNoteId: noteId,
    });
    if (!this.state.projectTasksLoaded) void this.refreshProjectTasks();
  }

  /** Open the global quick-capture panel from any screen. */
  openCapture() {
    this.set({ captureOpen: true, captureResolveOpen: false });
    void this.refreshNoteCaptures();
  }

  closeCapture() {
    this.set({ captureOpen: false });
  }

  /** Open the dedicated modal that resolves notes without a destination. */
  openCaptureResolve() {
    this.set({ captureResolveOpen: true, captureOpen: false });
    void this.refreshNoteCaptures();
  }

  closeCaptureResolve() {
    this.set({ captureResolveOpen: false });
  }

  async refreshNoteCaptures() {
    try {
      const res = await fetch("/api/note-captures");
      if (!res.ok) return;
      const data = await res.json();
      const captures = Array.isArray(data.captures) ? (data.captures as NoteCaptureView[]) : [];
      this.set({ noteCaptures: captures, noteCapturesLoaded: true });
    } catch {
      // The tray is an enhancement, not the note store; a failed read leaves
      // the last known list in place and the next stream hint retries it.
    }
  }

  /** Apply one capture pushed by the server without a full list read. */
  upsertNoteCapture(capture: NoteCaptureView) {
    const rest = this.state.noteCaptures.filter((item) => item.id !== capture.id);
    this.set({
      noteCaptures: [capture, ...rest]
        .sort((a, b) => b.createdAt.localeCompare(a.createdAt))
        .slice(0, 30),
      noteCapturesLoaded: true,
    });
  }

  /** Route a failed/unresolved capture to a chosen project. */
  async resolveNoteCapture(captureId: string, projectId: string) {
    return postCommand("note.capture.resolve", { captureId, projectId });
  }

  async retryNoteCapture(captureId: string) {
    return postCommand("note.capture.retry", { captureId });
  }

  async acknowledgeNoteCapture(captureId: string) {
    return postCommand("note.capture.ack", { captureId });
  }

  /** Move a filed note; the capture tray must follow the note's new project. */
  async transferNote(capture: NoteCaptureView, targetProjectId: string) {
    if (!capture.projectNoteId || !capture.projectId) {
      return { ok: false as const, error: "This note is not filed yet." };
    }
    const result = await postCommand("projectNote.transfer", {
      projectId: capture.projectId,
      noteId: capture.projectNoteId,
      targetProjectId,
    });
    if (result.ok) void this.refreshNoteCaptures();
    return result;
  }

  /** Open one project in the portfolio without leaving the projects page. */
  openProject(id: string) {
    this.set({ view: "projects", projectDetailId: id, projectDetailTab: "overview" });
  }

  closeProject() {
    this.set({ projectDetailId: null });
  }

  /**
   * Open a project in Engineering, revealing it when the tab filters would
   * hide it. The portfolio is unfiltered, so its "Open engineering" action must
   * not silently land on an empty list.
   */
  focusProject(id: string) {
    const visible = this.visibleProjects().some((project) => project.id === id);
    this.set({
      view: "workspace",
      projectId: id,
      ...(visible ? {} : { projectFilters: DEFAULT_PROJECT_FILTERS }),
    });
  }

  /** Planning tasks after the board's own project + text filters. */
  visibleProjectTasks(): ProjectTaskSummary[] {
    return filterProjectTasks(this.state.projectTasks, this.state.projects, this.state.boardFilters);
  }

  setBoardFilters(patch: Partial<BoardFilters>) {
    const next: BoardFilters = {
      ...this.state.boardFilters,
      ...patch,
      projectIds:
        patch.projectIds !== undefined
          ? [...new Set(patch.projectIds)]
          : this.state.boardFilters.projectIds,
    };
    saveBoardFilters(next);
    this.set({ boardFilters: next });
  }

  toggleBoardProject(projectId: string) {
    const current = this.state.boardFilters.projectIds;
    this.setBoardFilters({
      projectIds: current.includes(projectId)
        ? current.filter((id) => id !== projectId)
        : [...current, projectId],
    });
  }

  clearBoardFilters() {
    this.setBoardFilters(DEFAULT_BOARD_FILTERS);
  }

  async refreshProjectTasks() {
    try {
      const res = await fetch("/api/project-tasks");
      if (!res.ok) return;
      const data = await res.json();
      const tasks = Array.isArray(data.tasks) ? (data.tasks as ProjectTaskSummary[]) : [];
      // The detail page is addressed by id; if the task was deleted in another
      // window, fall back to the board instead of showing a stale page.
      const detailStillExists =
        !this.state.projectTaskDetailId ||
        tasks.some((task) => task.id === this.state.projectTaskDetailId);
      this.set({
        projectTasks: sortProjectTasks(tasks),
        projectTasksLoaded: true,
        ...(detailStillExists ? {} : { projectTaskDetailId: null }),
      });
    } catch {
      /* the SSE hint or the next open retries */
    }
  }

  /**
   * Move a card to a column and position.
   *
   * The list is updated before the request so a drag does not snap back while
   * the round trip finishes. A rejected command restores the pre-move board and
   * reports why, so a failure never leaves a status on screen that the server
   * refused. The read-back that follows is the safe recovery when another
   * window changed the same column.
   */
  async reorderProjectTask(
    taskId: string,
    status: ProjectTaskStatus,
    beforeId?: string | null,
    afterId?: string | null,
    trigger: "drag" | "reorder" | "keyboard" | "status_edit" | "board" = "board",
  ): Promise<{ ok: boolean; error?: string }> {
    const moving = this.projectTask(taskId);
    if (!moving) return { ok: false, error: "Unknown planning task" };

    const previousTasks = this.state.projectTasks;
    const destination = this.state.projectTasks
      .filter((task) => task.status === status && task.id !== taskId)
      .sort((a, b) => a.sortOrder - b.sortOrder || a.createdAt.localeCompare(b.createdAt));
    const ordered = reorderProjectTaskIds(
      destination.map((task) => task.id),
      taskId,
      beforeId,
      afterId,
    );
    const position = new Map(ordered.map((id, index) => [id, index]));
    const next = this.state.projectTasks.map((task) => {
      if (task.id === taskId) {
        return { ...task, status, sortOrder: position.get(task.id) ?? destination.length, updatedAt: new Date().toISOString() };
      }
      if (task.status === status && position.has(task.id)) {
        return { ...task, sortOrder: position.get(task.id)! };
      }
      return task;
    });
    this.set({ projectTasks: sortProjectTasks(next), boardError: null });

    const restore = (message: string) => this.set({ projectTasks: previousTasks, boardError: message });

    try {
      const body = await postCommand("projectTask.reorder", { taskId, status, taskIds: ordered, trigger });
      if (!body.ok) {
        const detail = body.error || "The board changed before the move was saved.";
        restore(`Could not move the card. ${detail}`);
        await this.refreshProjectTasks();
        return { ok: false, error: detail };
      }
      const result = body.result ?? {};
      if (typeof result.startError === "string" && result.startError) {
        this.set({ banner: result.startError });
      } else if (result.requiresApproval === true) {
        this.set({
          banner:
            typeof result.startMessage === "string" && result.startMessage
              ? result.startMessage
              : "Approval requested. The worker starts once the approval card is approved.",
        });
      } else if (typeof result.startMessage === "string" && result.startMessage) {
        this.set({ banner: result.startMessage });
      } else if (result.started === true) {
        this.set({ banner: moving.kind === "design" ? "Design started. Open Design to review the output." : "Ticket claimed and an agent was started for this card." });
      }
      // The command updates the board through SSE, but re-reading makes the
      // new workstream/assignee visible even if that hint is missed.
      await this.refreshProjectTasks();
      return { ok: true };
    } catch {
      const message = "Could not save the move. The board was restored.";
      restore(message);
      await this.refreshProjectTasks();
      return { ok: false, error: message };
    }
  }

  /**
   * Start the next design stage for a design ticket.
   *
   * This is the explicit human start action. It never spawns a worker: the
   * server runs the design loop and pauses at the next human gate.
   */
  async startDesignTicket(taskId: string, harness?: string): Promise<{ ok: boolean; error?: string }> {
    try {
      const res = await postCommand("design.ticket.start", {
        taskId,
        ...(harness ? { harness } : {}),
      });
      if (!res.ok) {
        this.set({ boardError: res.error ?? "The design ticket could not be started." });
        await this.refreshProjectTasks();
        await this.loadProjectTask(taskId);
        return { ok: false, error: res.error };
      }
      this.invalidateProjectTask(taskId);
      await this.refreshProjectTasks();
      await this.loadProjectTask(taskId);
      return { ok: true };
    } catch {
      const message = "Could not start the design ticket.";
      this.set({ boardError: message });
      return { ok: false, error: message };
    }
  }

  /** Refresh the board when a running workstream changes its result. */
  private scheduleBoardRefresh() {
    if (!this.state.projectTasksLoaded) return;
    if (this.boardRefreshTimer) return;
    this.boardRefreshTimer = setTimeout(() => {
      this.boardRefreshTimer = null;
      void this.refreshProjectTasks();
    }, 1500);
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

    void postCommand("project.reorder", { projectIds: next })
      .then(async (body) => {
        if (!body.ok) {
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
    const detailStillExists =
      !this.state.projectDetailId || snapshot.projects.some((project) => project.id === this.state.projectDetailId);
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
      projectDetailId: detailStillExists ? this.state.projectDetailId : null,
    });
  }

  upsertWorkstream(ws: WorkstreamView) {
    const rest = this.state.workstreams.filter((w) => w.id !== ws.id);
    const archivedRest = this.state.archived.filter((w) => w.id !== ws.id);

    // A board card shows linked execution progress and results, so a
    // projection change is a reason to re-read it — coalesced because a
    // streaming run produces many of these.
    if (ws.projectTaskId) this.scheduleBoardRefresh();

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

  /**
   * Ask the runtime that reported a harness to re-read its live models.
   *
   * The command updates the stored capabilities before it resolves, so the
   * follow-up harness read is the authoritative new list. A failure is returned
   * rather than swallowed: the picker shows it next to the retry button.
   */
  async refreshHarnessModels(adapter: string) {
    const harness = this.state.harnesses.find(
      (row) => row.adapter === adapter || row.id === adapter,
    );
    const res = await postCommand("harness.models.refresh", {
      ...(harness?.id ? { harnessId: harness.id } : {}),
      ...(harness?.runtimeId ? { runtimeId: harness.runtimeId } : {}),
    });
    await this.refreshHarnesses();
    return res;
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
      void this.refreshNoteCaptures();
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
      else if (payload.kind === "chat") this.emitChat(payload);
      else if (payload.kind === "workstream") this.upsertWorkstream(payload.workstream);
      else if (payload.kind === "design") {
        this.set({ designVersion: (this.state.designVersion ?? 0) + 1 });
      } else if (payload.kind === "planning") {
        this.set({ planningVersion: (this.state.planningVersion ?? 0) + 1 });
      } else if (payload.kind === "notes") {
        this.set({ notesVersion: (this.state.notesVersion ?? 0) + 1 });
      } else if (payload.kind === "note-capture" && payload.capture) {
        const capture = payload.capture as NoteCaptureView;
        this.upsertNoteCapture(capture);
        // Only a successful filing is a transient toast. Unresolved and failed
        // captures drive the persistent prompt, so they cannot be dismissed
        // into a lost note.
        if (capture.status === "filed") this.set({ captureNotice: capture });
      } else if (payload.kind === "note-captures") {
        void this.refreshNoteCaptures();
      } else if (payload.kind === "board") {
        if (this.state.projectTasksLoaded) void this.refreshProjectTasks();
      } else if (payload.kind === "projects") {
        void this.refreshSnapshot();
        // A managed project can be renamed or lose its last repository while
        // the dialog is open; re-read the collection too.
        void this.refreshProjectTasks();
      } else if (payload.kind === "runtime") {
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
    if (this.boardRefreshTimer) {
      clearTimeout(this.boardRefreshTimer);
      this.boardRefreshTimer = null;
    }
  }
}

export const store = new Store();
