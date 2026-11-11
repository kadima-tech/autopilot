import { useEffect, useMemo, useRef, useState } from "react";
import {
  DESIGN_STAGE_LABELS,
  PROJECT_TASK_STATUSES,
  type ImageOutput,
  type ProjectTaskDesignBlock,
  type ProjectTaskStatus,
  type ProjectTaskSummary,
  type ProjectTaskView,
  type WorkstreamStatus,
} from "@autopilot/contracts";
import { store, filterProjectTasks, isTaskIgnorable, BOARD_SCOPES, BOARD_SCOPE_LABELS, type BoardScope, type UiState } from "../lib/store";
import { BOARD_TASK_MIME, draggedTaskId, isBoardTaskTransfer, type BoardTaskTransfer } from "../lib/boardDrag";
import { ImageGallery } from "./ImageGallery";
import { GithubReconnect } from "./GithubReconnect";
import * as I from "./icons";

/** Cards rendered per column before "Show more". */
const COLUMN_PAGE = 30;

const COLUMNS: Array<{ status: ProjectTaskStatus; label: string; empty: string }> = [
  { status: "backlog", label: "Backlog", empty: "Ideas and unplanned work" },
  { status: "planned", label: "Planned", empty: "Ready to be picked up" },
  { status: "in_progress", label: "In Progress", empty: "Agents are working on it" },
  { status: "in_review", label: "In Review", empty: "Work waiting on a human" },
  { status: "done", label: "Done", empty: "Shipped or merged" },
  { status: "cancelled", label: "Cancelled", empty: "Work no longer needed" },
];

function statusTone(status: WorkstreamStatus): string {
  switch (status) {
    case "done":
    case "running":
      return "green";
    case "needs_action":
    case "failed":
      return "red";
    case "ready_for_review":
    case "ready_to_merge":
      return "violet";
    case "in_progress":
    case "queued":
      return "amber";
    default:
      return "dim";
  }
}

function statusLabel(status: WorkstreamStatus): string {
  return status.replace(/_/g, " ");
}

function projectName(state: UiState, projectId: string): string {
  return state.projects.find((project) => project.id === projectId)?.name ?? "Unknown project";
}

function assigneeInitials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0]!.slice(0, 2).toUpperCase();
  return `${parts[0]![0] ?? ""}${parts.at(-1)![0] ?? ""}`.toUpperCase();
}

function sourceLabel(task: ProjectTaskSummary): string {
  const provider =
    task.externalSource === "linear"
      ? "Linear"
      : task.externalSource === "github"
        ? "GitHub"
        : task.externalSource ?? "External";
  const ticket = task.externalIdentifier ?? (task.externalNumber ? `#${task.externalNumber}` : null);
  return ticket ? `${provider} · ${ticket}` : provider;
}

/** The design loop state is shown on the same card as board status. */
function designLabel(task: ProjectTaskSummary): string | null {
  if (task.kind !== "design") return null;
  if (!task.design) return "Design · not started";
  const gate = task.design.awaitingGate ? ` · ${task.design.awaitingGate.toUpperCase()} pending` : "";
  return `Design · ${task.design.stage}${gate}`;
}

/**
 * What the blocked-by label says: the linked design ticket, then where it is.
 *
 * The board never computes the block itself; the API read model derives it from
 * the design review so the label and the filter cannot disagree.
 */
function blockedByLabel(block: ProjectTaskDesignBlock): { title: string; detail: string } {
  const stage = block.stage ? DESIGN_STAGE_LABELS[block.stage] : "Not started";
  const gate = block.awaitingGate ? `${block.awaitingGate.toUpperCase()} pending` : "";
  return {
    title: `Blocked by ${block.designTaskTitle}`,
    detail: gate ? `${stage} · ${gate}` : stage,
  };
}

/** Result images are per workstream; show each image once on the card. */
function cardImages(task: ProjectTaskSummary): ImageOutput[] {
  const seen = new Set<string>();
  const images: ImageOutput[] = [];
  for (const ws of task.workstreams) {
    for (const image of ws.resultImages) {
      if (seen.has(image.id)) continue;
      seen.add(image.id);
      images.push(image);
    }
  }
  return images.slice(0, 3);
}

function resultSummary(task: ProjectTaskSummary): string | null {
  for (const ws of task.workstreams) {
    if (ws.resultSummary) return ws.resultSummary;
  }
  return null;
}

function ProjectTaskCard({
  state,
  task,
  columnTasks,
  dragging,
  dropTarget,
  compact,
  onOpen,
  onSpawn,
  onDragStart,
  onDragEnd,
  onDragOverCard,
  onDropCard,
  onMoveUp,
  onMoveDown,
  onMoveStatus,
  onToggleIgnored,
}: {
  state: UiState;
  task: ProjectTaskSummary;
  columnTasks: ProjectTaskSummary[];
  dragging: boolean;
  dropTarget: "before" | "after" | null;
  compact: boolean;
  onOpen: () => void;
  onSpawn: () => void;
  onDragStart: (event: React.DragEvent) => void;
  onDragEnd: () => void;
  onDragOverCard: (event: React.DragEvent, position: "before" | "after") => void;
  onDropCard: (event: React.DragEvent, position: "before" | "after") => void;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onMoveStatus: (direction: -1 | 1) => void;
  onToggleIgnored: () => void;
}) {
  const index = columnTasks.findIndex((item) => item.id === task.id);
  const images = cardImages(task);
  const summary = resultSummary(task);
  const done = task.workstreams.filter((ws) => ws.status === "done").length;
  const columnIndex = COLUMNS.findIndex((column) => column.status === task.status);
  const previous = columnIndex > 0 ? COLUMNS[columnIndex - 1] : null;
  const next = columnIndex >= 0 ? COLUMNS[columnIndex + 1] : null;
  const blockedLabel = task.designBlock ? blockedByLabel(task.designBlock) : null;
  const canIgnore = isTaskIgnorable(task);
  const ignoredLabel = canIgnore && task.ignored ? `Ignored · ${sourceLabel(task)}` : null;
  const [githubReconnectOpen, setGithubReconnectOpen] = useState(false);
  const githubIntegration =
    state.projects
      .find((candidate) => candidate.id === task.projectId)
      ?.integrations?.find((integration) => integration.provider === "github") ?? null;
  const needsGithubReauth =
    task.delivery.needsReauthorization && task.delivery.provider === "github";

  /**
   * Where a release over this card inserts the moving card: the top half means
   * before it, the bottom half means after it. The same measurement drives
   * dragenter, dragover and drop so the insertion line cannot disagree with
   * where the card actually lands.
   */
  const dropPosition = (event: React.DragEvent): "before" | "after" => {
    const rect = event.currentTarget.getBoundingClientRect();
    return event.clientY < rect.top + rect.height / 2 ? "before" : "after";
  };

  return (
    <div
      className="board-card"
      role="button"
      tabIndex={0}
      draggable
      data-dragging={dragging}
      data-drop-target={dropTarget}
      data-compact={compact}
      data-blocked={task.designBlock ? "true" : "false"}
      data-ignored={canIgnore && task.ignored ? "true" : "false"}
      onClick={onOpen}
      onKeyDown={(event) => {
        // Buttons inside the card handle their own keys. Without this guard
        // Enter on "Move to …" would also open the task page.
        if (event.target !== event.currentTarget) return;
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          onOpen();
        }
      }}
      onDragStart={onDragStart}
      onDragEnd={onDragEnd}
      onDragEnter={(event) => {
        // WebKit only makes an element a drop target once dragenter is
        // cancelled. The column beside this card needs the same treatment.
        event.preventDefault();
        event.stopPropagation();
        onDragOverCard(event, dropPosition(event));
      }}
      onDragOver={(event) => {
        event.preventDefault();
        event.stopPropagation();
        event.dataTransfer.dropEffect = "move";
        onDragOverCard(event, dropPosition(event));
      }}
      onDrop={(event) => {
        event.preventDefault();
        event.stopPropagation();
        onDropCard(event, dropPosition(event));
      }}
    >
      <div className="board-card-top">
        <span className="board-card-title">{task.title}</span>
        <span className="board-card-priority" aria-label="Card controls">
          <button
            className="icon-btn tiny"
            title={previous ? `Move to ${previous.label}` : "Already in the first column"}
            aria-label={previous ? `Move ${task.title} to ${previous.label}` : `${task.title} is already in the first column`}
            disabled={!previous}
            onClick={(event) => {
              event.stopPropagation();
              onMoveStatus(-1);
            }}
          >
            <I.IconChevron size={11} style={{ transform: "rotate(90deg)" }} />
          </button>
          <button
            className="icon-btn tiny"
            title="Raise priority"
            aria-label={`Raise priority of ${task.title}`}
            disabled={index <= 0}
            onClick={(event) => {
              event.stopPropagation();
              onMoveUp();
            }}
          >
            <I.IconChevron size={11} style={{ transform: "rotate(180deg)" }} />
          </button>
          <button
            className="icon-btn tiny"
            title="Lower priority"
            aria-label={`Lower priority of ${task.title}`}
            disabled={index < 0 || index >= columnTasks.length - 1}
            onClick={(event) => {
              event.stopPropagation();
              onMoveDown();
            }}
          >
            <I.IconChevron size={11} />
          </button>
          <button
            className="icon-btn tiny"
            title={next ? `Move to ${next.label}` : "Already in the last column"}
            aria-label={next ? `Move ${task.title} to ${next.label}` : `${task.title} is already in the last column`}
            disabled={!next}
            onClick={(event) => {
              event.stopPropagation();
              onMoveStatus(1);
            }}
          >
            <I.IconChevron size={11} style={{ transform: "rotate(-90deg)" }} />
          </button>
        </span>
      </div>

      {blockedLabel && task.designBlock ? (
        <button
          type="button"
          className="board-card-blocked"
          aria-label={`Open design ticket ${task.designBlock.designTaskTitle} blocking ${task.title}`}
          title={`${blockedLabel.title} · ${blockedLabel.detail}`}
          onClick={(event) => {
            event.stopPropagation();
            store.openProjectTask(task.designBlock!.designTaskId);
          }}
        >
          <I.IconShield size={9} />
          <span className="board-card-blocked-text">
            <span className="board-card-blocked-title">{blockedLabel.title}</span>
            <span className="board-card-blocked-detail">{blockedLabel.detail}</span>
          </span>
        </button>
      ) : null}

      {ignoredLabel ? (
        <div className="board-card-ignored" role="status">
          <I.IconEyeOff size={10} />
          <span className="board-card-ignored-text">
            <strong>Ignored</strong>
            <span>{sourceLabel(task)}</span>
          </span>
        </div>
      ) : null}

      <div className="board-card-meta">
        <span>{projectName(state, task.projectId)}</span>
        {task.kind === "design" ? <span className="tag board-kind design">Design</span> : null}
        {needsGithubReauth ? (
          <button
            type="button"
            className="tag board-source local"
            title={task.delivery.reason ?? "Reconnect GitHub to resume issue sync"}
            onClick={(event) => {
              event.stopPropagation();
              setGithubReconnectOpen((open) => !open);
            }}
          >
            GitHub auth needed
          </button>
        ) : task.delivery.source !== "platform" && task.externalSource ? (
          <a
            className="tag board-source"
            href={task.externalUrl ?? undefined}
            target={task.externalUrl ? "_blank" : undefined}
            rel="noreferrer"
            title={[
              `Delivery source: ${task.delivery.label}`,
              task.externalIdentifier ?? task.externalId ?? "",
              task.sync?.pending ? "Local changes waiting to sync" : "",
            ]
              .filter(Boolean)
              .join("\n")}
            onClick={(event) => event.stopPropagation()}
          >
            {sourceLabel(task)}
          </a>
        ) : (
          <span
            className="tag board-source local"
            title={task.delivery.reason ?? "The Autopilot board is the source of truth"}
          >
            Platform
          </span>
        )}
        {canIgnore ? (
          <button
            type="button"
            className="board-card-ignore"
            data-active={task.ignored}
            aria-pressed={task.ignored}
            aria-label={
              task.ignored
                ? `Restore ignored external ticket ${task.title} from ${sourceLabel(task)}`
                : `Ignore external ticket ${task.title} from ${sourceLabel(task)}`
            }
            title={
              task.ignored
                ? "Bring this external ticket back to the default board"
                : "Hide this external ticket by default without cancelling or changing it"
            }
            onClick={(event) => {
              event.stopPropagation();
              onToggleIgnored();
            }}
          >
            {task.ignored ? <I.IconRestore size={10} /> : <I.IconEyeOff size={10} />}
            {task.ignored ? "Restore" : "Ignore"}
          </button>
        ) : null}
        {task.assignee ? (
          <span
            className="board-assignee"
            title={`Assigned to ${task.assignee.name}${task.assignee.email ? ` <${task.assignee.email}>` : ""}`}
          >
            <span className="board-assignee-avatar">{assigneeInitials(task.assignee.name)}</span>
            <span className="board-assignee-name">{task.assignee.name}</span>
          </span>
        ) : null}
        {task.sync?.pending ? (
          <span className="board-sync-pending" title="Local changes waiting to sync">
            ↻ sync
          </span>
        ) : null}
        {task.kind === "design" ? (
          <span className="faint" title="Design stage and pending human gate">
            {designLabel(task)}
          </span>
        ) : task.progress.total > 0 ? (
          <span title={`${done} of ${task.progress.total} workstreams merged`}>
            {done}/{task.progress.total} sub-tasks
          </span>
        ) : (
          <span className="faint">not started</span>
        )}
      </div>

      {needsGithubReauth && githubReconnectOpen ? (
        <div
          className="board-card-reconnect"
          onClick={(event) => event.stopPropagation()}
          onKeyDown={(event) => event.stopPropagation()}
        >
          <GithubReconnect
            projectId={task.projectId}
            {...(githubIntegration ? { integrationId: githubIntegration.id } : {})}
            label="Reconnect GitHub"
            compact
            disabled={githubIntegration?.auth?.reconnectable === false}
            disabledHint={
              githubIntegration?.auth?.reconnectable === false
                ? "Set GITHUB_OAUTH_CLIENT_ID in the checkout's .env and enable Device Flow on that OAuth App."
                : null
            }
            onReconnected={(message) => store.set({ banner: message })}
          />
        </div>
      ) : null}

      {!compact && task.progress.total > 0 ? (
        <div className="board-card-workstreams">
          {task.workstreams.slice(0, 3).map((ws) => (
            <span className={`board-ws-chip ${statusTone(ws.status)}`} key={ws.id} title={ws.branch}>
              <span className={`status-dot ${statusTone(ws.status)}`} />
              {statusLabel(ws.status)}
            </span>
          ))}
          {task.workstreams.length > 3 ? (
            <span className="board-ws-chip dim">+{task.workstreams.length - 3}</span>
          ) : null}
        </div>
      ) : null}

      {!compact && summary ? <div className="board-card-result">{summary.replace(/`/g, "")}</div> : null}
      {!compact && images.length > 0 ? (
        <ImageGallery images={images} compact className="board-card-images" />
      ) : null}

      {!compact ? (
        <div className="board-card-foot">
          <span className="board-card-stats">
            {task.stats.filesChanged > 0 ? (
              <>
                {task.stats.filesChanged} file{task.stats.filesChanged === 1 ? "" : "s"}
                <span className="add">+{task.stats.additions}</span>
                <span className="del">−{task.stats.deletions}</span>
              </>
            ) : task.progress.needsAction > 0 ? (
              <span className="warn">{task.progress.needsAction} need action</span>
            ) : (
              <span className="faint">No changes yet</span>
            )}
          </span>
          <button
            className="btn tiny board-spawn"
            disabled={task.status === "cancelled" || (task.kind === "design" && task.status === "done")}
            title={
              task.kind === "design"
                ? "Run the next design stage; it pauses at the next human gate and never starts a worker"
                : "Spawn a worker agent for this task"
            }
            onClick={(event) => {
              event.stopPropagation();
              onSpawn();
            }}
          >
            <I.IconPlay size={11} />
            {task.kind === "design" ? (task.status === "done" ? "Design done" : "Start design") : "Spawn"}
          </button>
        </div>
      ) : null}
    </div>
  );
}

export function ProjectTaskBoard({
  state,
  compact = false,
  onOpenTask,
}: {
  state: UiState;
  compact?: boolean;
  /** Let the context pane open a task in its own panel instead of a full page. */
  onOpenTask?: (task: ProjectTaskSummary) => void;
}) {
  const [filterOpen, setFilterOpen] = useState(false);
  const [draggingId, setDraggingId] = useState<string | null>(null);
  // `draggingId` drives the render (dimmed card, insertion line). The ref is
  // the synchronous copy the drop handlers use: on some browsers a drop can
  // arrive before React has committed the dragstart state, and its
  // DataTransfer payload may be unreadable.
  const draggingRef = useRef<string | null>(null);
  // A planner can hold thousands of tasks. Rendering every card on every store
  // update blocks the main thread for hundreds of milliseconds (40k+ DOM nodes
  // for a real board), which reads as the UI freezing. Columns open with a page
  // and grow on demand.
  const [columnPage, setColumnPage] = useState<Record<string, number>>({});
  const [dropStatus, setDropStatus] = useState<ProjectTaskStatus | null>(null);
  const [dropTarget, setDropTarget] = useState<{
    taskId: string;
    position: "before" | "after";
    status: ProjectTaskStatus;
  } | null>(null);
  const filterRef = useRef<HTMLDivElement | null>(null);
  const identityRef = useRef<HTMLDivElement | null>(null);
  const [identityOpen, setIdentityOpen] = useState(false);
  const [viewerName, setViewerName] = useState("");
  const [viewerEmail, setViewerEmail] = useState("");
  const [viewerId, setViewerId] = useState("");
  const [identityError, setIdentityError] = useState<string | null>(null);

  const filters = state.boardFilters;
  const scope: BoardScope = filters.scope ?? "all";
  const viewer = filters.viewer ?? null;
  // The unfiltered-by-scope list is the base for the hidden count. The board
  // must never make a card disappear without saying how many it hid, and both
  // revealable categories are shown here so neither count depends on a toggle.
  const baseTasks = filterProjectTasks(state.projectTasks, state.projects, {
    ...filters,
    showDesignBlocked: true,
    showIgnored: true,
    scope: "all",
  });
  // Design blocks and ignored tickets are shown here so their counts and the
  // scope count are independent of the two reveal toggles.
  const scopedRevealableShown = filterProjectTasks(state.projectTasks, state.projects, {
    ...filters,
    showDesignBlocked: true,
    showIgnored: true,
  });
  const tasks = filterProjectTasks(state.projectTasks, state.projects, filters);
  const blockedCount = scopedRevealableShown.filter((task) => task.designBlock).length;
  const ignoredCount = scopedRevealableShown.filter(
    (task) => task.ignored && isTaskIgnorable(task),
  ).length;
  const hiddenBlockedCount = filters.showDesignBlocked ? 0 : blockedCount;
  const hiddenIgnoredCount = filters.showIgnored ? 0 : ignoredCount;
  const hiddenByScope = baseTasks.length - scopedRevealableShown.length;
  const scopeCount = (value: BoardScope) =>
    filterProjectTasks(state.projectTasks, state.projects, { ...filters, scope: value }).length;
  const scopeHiddenByColumn = useMemo(() => {
    const counts = new Map<ProjectTaskStatus, number>();
    for (const task of baseTasks) counts.set(task.status, (counts.get(task.status) ?? 0) + 1);
    for (const task of scopedRevealableShown) {
      counts.set(task.status, Math.max(0, (counts.get(task.status) ?? 0) - 1));
    }
    return counts;
  }, [baseTasks, scopedRevealableShown]);
  const toggleDesignBlocked = () =>
    store.setBoardFilters({ showDesignBlocked: !filters.showDesignBlocked });
  const toggleIgnored = () => store.setBoardFilters({ showIgnored: !filters.showIgnored });

  const openIdentity = () => {
    setViewerName(viewer?.name ?? "");
    setViewerEmail(viewer?.email ?? "");
    setViewerId(viewer?.id ?? "");
    setIdentityError(null);
    setIdentityOpen(true);
  };

  const saveIdentity = () => {
    const name = viewerName.trim();
    if (!name) {
      setIdentityError("A name is required so the board can tell which tickets are yours.");
      return;
    }
    store.setBoardFilters({
      viewer: {
        id: viewerId.trim() || null,
        name,
        email: viewerEmail.trim() || null,
      },
    });
    setIdentityOpen(false);
  };

  const clearIdentity = () => {
    store.setBoardFilters({ viewer: null, ...(scope === "mine" ? { scope: "all" as BoardScope } : {}) });
    setIdentityOpen(false);
  };

  const grouped = useMemo(() => {
    const map = new Map<ProjectTaskStatus, ProjectTaskSummary[]>();
    for (const status of PROJECT_TASK_STATUSES) map.set(status, []);
    for (const task of tasks) {
      const list = map.get(task.status) ?? [];
      list.push(task);
      map.set(task.status, list);
    }
    for (const list of map.values()) {
      list.sort((a, b) => a.sortOrder - b.sortOrder || a.createdAt.localeCompare(b.createdAt));
    }
    return map;
  }, [tasks]);

  useEffect(() => {
    if (!filterOpen) return;
    const onPointerDown = (event: MouseEvent) => {
      if (filterRef.current?.contains(event.target as Node)) return;
      const target = event.target as Element | null;
      if (target?.closest(".board-filter-btn")) return;
      setFilterOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setFilterOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [filterOpen]);

  useEffect(() => {
    if (!identityOpen) return;
    const onPointerDown = (event: MouseEvent) => {
      if (identityRef.current?.contains(event.target as Node)) return;
      const target = event.target as Element | null;
      if (target?.closest(".board-identity-btn")) return;
      setIdentityOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setIdentityOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [identityOpen]);

  const openNew = (status: ProjectTaskStatus) =>
    store.set({ projectTaskNew: true, projectTaskNewStatus: status, projectTaskEditId: null });

  const spawn = (task: ProjectTaskSummary) => {
    if (task.kind === "design") {
      void store.startDesignTicket(task.id);
      return;
    }
    store.set({ composerOpen: true, composerTaskId: task.id, projectTaskEditId: null });
  };

  const move = (task: ProjectTaskSummary, direction: -1 | 1) => {
    const column = grouped.get(task.status) ?? [];
    const index = column.findIndex((item) => item.id === task.id);
    const neighbour = column[index + direction];
    if (!neighbour) return;
    if (direction < 0) void store.reorderProjectTask(task.id, task.status, neighbour.id, null, "reorder");
    else void store.reorderProjectTask(task.id, task.status, null, neighbour.id, "reorder");
  };

  const moveTo = (
    taskId: string,
    status: ProjectTaskStatus,
    beforeId?: string | null,
    afterId?: string | null,
    trigger: "drag" | "keyboard" = "keyboard",
  ) => {
    void store.reorderProjectTask(taskId, status, beforeId, afterId, trigger);
    draggingRef.current = null;
    setDraggingId(null);
    setDropStatus(null);
    setDropTarget(null);
  };

  /**
   * Keyboard/pointer fallback for moving between columns. Dragging is not
   * available to every user or every input device, so the card exposes the
   * same status move as two explicit buttons.
   */
  const moveStatus = (task: ProjectTaskSummary, direction: -1 | 1) => {
    const index = COLUMNS.findIndex((column) => column.status === task.status);
    const target = COLUMNS[index + direction];
    if (!target) return;
    moveTo(task.id, target.status);
  };

  /**
   * Whether this drag can move a planning card.
   *
   * The private MIME type is authoritative. Older callers (and synthetic
   * events) may only provide `text/plain`, so that is accepted when it names a
   * task on the board; a project tab id or a random text selection is not.
   */
  const isBoardDrag = (transfer: BoardTaskTransfer | null | undefined): boolean => {
    if (isBoardTaskTransfer(transfer) || draggingRef.current) return true;
    const candidate = draggedTaskId(transfer);
    return Boolean(candidate && store.projectTask(candidate));
  };

  const selectedProjects = state.boardFilters.projectIds;
  const activeFilterCount = selectedProjects.length + (state.boardFilters.query.trim() ? 1 : 0);
  const taskCountLabel = `${tasks.length} task${tasks.length === 1 ? "" : "s"}`;
  const activeScopeLabel = BOARD_SCOPE_LABELS[scope];
  const scopeEmptyMessage =
    scope === "mine"
      ? viewer
        ? `No tickets are assigned to ${viewer.name} in this view.`
        : "No one is set as you yet, so the board cannot tell which tickets are yours."
      : scope === "ready"
        ? "Nothing is ready to pick up in this view."
        : null;
  const columnEmptyMessage = (status: ProjectTaskStatus, fallback: string) => {
    if (scope === "mine" && viewer) return `Nothing assigned to ${viewer.name} here`;
    if (scope === "mine") return "Set who you are to fill this view";
    if (scope === "ready" && status !== "cancelled" && status !== "done") return "Nothing ready to pick up here";
    return fallback;
  };

  return (
    <div className={compact ? "board-view board-view-compact" : "board-view"} data-board-variant={compact ? "compact" : "full"}>
      {compact ? null : (
        <div className="board-head">
          <div className="board-title-block">
            <span className="board-eyebrow">Project management</span>
            <h1 className="board-title">Planning</h1>
            <span className="board-sub">
              {taskCountLabel}
              {selectedProjects.length > 0
                ? ` across ${selectedProjects.length} project${selectedProjects.length === 1 ? "" : "s"}`
                : " across every project"}
              {blockedCount > 0 ? (
                <span className="board-blocked-summary">
                  {hiddenBlockedCount > 0
                    ? ` · ${hiddenBlockedCount} blocked by design hidden`
                    : ` · ${blockedCount} blocked by design shown`}
                </span>
              ) : null}
              {ignoredCount > 0 ? (
                <span className="board-ignored-summary">
                  {hiddenIgnoredCount > 0
                    ? ` · ${hiddenIgnoredCount} ignored hidden`
                    : ` · ${ignoredCount} ignored shown`}
                </span>
              ) : null}
            </span>
          </div>

        <div className="board-controls">
          <div className="board-search">
            <I.IconSearch size={13} />
            <input
              value={state.boardFilters.query}
              placeholder="Filter tasks…"
              aria-label="Filter tasks"
              onChange={(event) => store.setBoardFilters({ query: event.target.value })}
            />
          </div>

          <button
            className="btn board-filter-btn"
            data-active={activeFilterCount > 0}
            onClick={() => setFilterOpen((open) => !open)}
            aria-label="Filter board by project"
            aria-expanded={filterOpen}
            title="Filter by project"
          >
            <I.IconFilter size={13} />
            Projects
            {selectedProjects.length > 0 ? <span className="count attention">{selectedProjects.length}</span> : null}
          </button>

          <button
            className="btn board-blocked-btn"
            data-active={filters.showDesignBlocked}
            aria-pressed={filters.showDesignBlocked}
            aria-label={
              filters.showDesignBlocked
                ? "Hide tickets blocked by an unapproved design"
                : "Show tickets blocked by an unapproved design"
            }
            title={
              filters.showDesignBlocked
                ? "Hide tickets whose linked design is not approved yet"
                : "Show tickets whose linked design is not approved yet"
            }
            onClick={toggleDesignBlocked}
          >
            <I.IconShield size={13} />
            Blocked by design
            {blockedCount > 0 ? (
              <span className={`count${hiddenBlockedCount > 0 ? " attention" : ""}`}>{blockedCount}</span>
            ) : null}
          </button>

          <button
            className="btn board-ignored-btn"
            data-active={filters.showIgnored}
            aria-pressed={filters.showIgnored}
            aria-label={
              filters.showIgnored
                ? "Hide ignored external tickets"
                : "Show ignored external tickets"
            }
            title={
              filters.showIgnored
                ? "Hide tickets imported from a tracker that you ignored"
                : "Show tickets imported from a tracker that you ignored"
            }
            onClick={toggleIgnored}
          >
            <I.IconEyeOff size={13} />
            Ignored
            {ignoredCount > 0 ? (
              <span className={`count${hiddenIgnoredCount > 0 ? " attention" : ""}`}>{ignoredCount}</span>
            ) : null}
          </button>

          <button className="btn primary" onClick={() => openNew("backlog")}>
            <I.IconPlus size={13} />
            New task
          </button>

          {filterOpen && (
            <div className="project-filter board-filter" role="dialog" aria-label="Filter board by project" ref={filterRef}>
              <div className="project-filter-head">
                <span>Projects on this board</span>
                {activeFilterCount > 0 ? (
                  <button className="btn tiny" onClick={() => store.clearBoardFilters()}>
                    Clear
                  </button>
                ) : null}
              </div>
              <div className="filter-section">
                <span className="section-title">Show work from</span>
                <div className="org-list">
                  {state.projects.map((project) => {
                    const selected = selectedProjects.includes(project.id);
                    return (
                      <button
                        key={project.id}
                        className="org-chip"
                        data-active={selected}
                        aria-pressed={selected}
                        onClick={() => store.toggleBoardProject(project.id)}
                      >
                        <span className="org-check">{selected ? <I.IconCheck size={11} /> : null}</span>
                        <span className="grow">{project.name}</span>
                        <span className="org-count">{project.organization ?? "Local"}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
              <div className="project-filter-foot">
                <span>Nothing selected shows every project.</span>
                <span className="hint">Select several to see them on one board.</span>
              </div>
            </div>
          )}
        </div>
      </div>
      )}

      <div
        className={compact ? "board-scope-bar compact" : "board-scope-bar"}
        role="group"
        aria-label="Board scope"
      >
        <span className="board-scope-label">View</span>
        {BOARD_SCOPES.map((value) => (
          <button
            key={value}
            className="btn tiny board-scope-btn"
            data-scope={value}
            data-active={scope === value}
            aria-pressed={scope === value}
            aria-label={`Show ${BOARD_SCOPE_LABELS[value]}`}
            title={
              value === "mine"
                ? "Tickets assigned to you"
                : value === "ready"
                  ? "Unassigned tickets that are not blocked and not already running"
                  : "Every ticket in the current project and text filters"
            }
            onClick={() => store.setBoardFilters({ scope: value })}
          >
            {BOARD_SCOPE_LABELS[value]}
            <span className="count">{scopeCount(value)}</span>
          </button>
        ))}
        <span className={scope === "all" ? "board-scope-hint" : "board-scope-hidden"} role="status">
          {scope === "all"
            ? "Every ticket that matches the project and text filters"
            : hiddenByScope > 0
              ? `${hiddenByScope} hidden by ${activeScopeLabel}`
              : `${activeScopeLabel} hides nothing here`}
        </span>
        <span className="grow" />
        <div className="board-identity-wrap" ref={identityRef}>
          <button
            type="button"
            className="btn tiny board-identity-btn"
            data-active={Boolean(viewer)}
            aria-expanded={identityOpen}
            aria-label={viewer ? `Board identity: ${viewer.name}` : "Set who you are on the board"}
            title={
              viewer
                ? `My work matches tickets assigned to ${viewer.name}`
                : "Tell the board who you are so My work can find your tickets"
            }
            onClick={() => (identityOpen ? setIdentityOpen(false) : openIdentity())}
          >
            {viewer ? `You: ${viewer.name}` : "Set who you are"}
          </button>
          {identityOpen ? (
            <form
              className="project-filter board-identity"
              role="dialog"
              aria-label="Who you are"
              onSubmit={(event) => {
                event.preventDefault();
                saveIdentity();
              }}
            >
              <div className="project-filter-head">
                <span>Who you are</span>
                <button
                  type="button"
                  className="icon-btn tiny"
                  aria-label="Close identity settings"
                  onClick={() => setIdentityOpen(false)}
                >
                  ×
                </button>
              </div>
              <p className="hint">
                The board has no sign-in. This stays in this browser and is matched to a ticket&apos;s
                owner by tracker id, then email, then name.
              </p>
              <label className="field">
                Your name
                <input
                  aria-label="Your name"
                  value={viewerName}
                  placeholder="e.g. Ada Lovelace"
                  onChange={(event) => setViewerName(event.target.value)}
                />
              </label>
              <label className="field">
                Email (optional)
                <input
                  aria-label="Your email"
                  type="email"
                  value={viewerEmail}
                  placeholder="ada@example.com"
                  onChange={(event) => setViewerEmail(event.target.value)}
                />
              </label>
              <label className="field">
                Tracker user id (optional)
                <input
                  aria-label="Your tracker user id"
                  value={viewerId}
                  placeholder="Linear user id"
                  onChange={(event) => setViewerId(event.target.value)}
                />
              </label>
              {identityError ? (
                <p className="error-text" role="alert">
                  {identityError}
                </p>
              ) : null}
              <div className="row">
                <button type="submit" className="btn primary tiny">
                  Save identity
                </button>
                {viewer ? (
                  <button type="button" className="btn tiny" onClick={clearIdentity}>
                    Clear
                  </button>
                ) : null}
              </div>
            </form>
          ) : null}
        </div>
      </div>

      {state.boardError ? (
        <div className="banner board-error" role="alert">
          <span>{state.boardError}</span>
          <button
            className="icon-btn tiny"
            aria-label="Dismiss board error"
            onClick={() => store.set({ boardError: null })}
          >
            ×
          </button>
        </div>
      ) : null}

      {compact && (blockedCount > 0 || filters.showDesignBlocked) ? (
        <div className="board-compact-blocked" role="status">
          <I.IconShield size={11} />
          <span>
            {hiddenBlockedCount > 0
              ? `${hiddenBlockedCount} blocked by design hidden`
              : `${blockedCount} blocked by design shown`}
          </span>
          <span className="grow" />
          <button
            className="btn tiny"
            aria-pressed={filters.showDesignBlocked}
            onClick={toggleDesignBlocked}
          >
            {filters.showDesignBlocked ? "Hide" : "Show"}
          </button>
        </div>
      ) : null}

      {compact && (ignoredCount > 0 || filters.showIgnored) ? (
        <div className="board-compact-ignored" role="status">
          <I.IconEyeOff size={11} />
          <span>
            {hiddenIgnoredCount > 0
              ? `${hiddenIgnoredCount} ignored hidden`
              : `${ignoredCount} ignored shown`}
          </span>
          <span className="grow" />
          <button
            className="btn tiny"
            aria-pressed={filters.showIgnored}
            onClick={toggleIgnored}
          >
            {filters.showIgnored ? "Hide" : "Show"}
          </button>
        </div>
      ) : null}

      {!state.projectTasksLoaded ? (
        <div className="board-empty-hint">
          <I.IconRefresh size={16} />
          <span>Loading planning tasks…</span>
        </div>
      ) : tasks.length === 0 ? (
        <div className="board-empty-hint" data-empty-scope={scope}>
          <I.IconLayers size={16} />
          <span className="grow">
            {scopeEmptyMessage ??
              "No planning tasks match this view. Create one to describe what you intend to do — it does not start an agent."}
            {scope !== "all" && hiddenByScope > 0
              ? ` ${hiddenByScope} ticket${hiddenByScope === 1 ? " is" : "s are"} hidden by ${activeScopeLabel}.`
              : ""}
            {hiddenBlockedCount > 0
              ? ` ${hiddenBlockedCount} ticket${hiddenBlockedCount === 1 ? " is" : "s are"} hidden because ${hiddenBlockedCount === 1 ? "its" : "their"} design is not approved.`
              : ""}
            {hiddenIgnoredCount > 0
              ? ` ${hiddenIgnoredCount} external ticket${hiddenIgnoredCount === 1 ? " is" : "s are"} hidden because you ignored ${hiddenIgnoredCount === 1 ? "it" : "them"}.`
              : ""}
          </span>
          {scope === "mine" && !viewer ? (
            <button className="btn tiny" onClick={openIdentity}>
              Set who you are
            </button>
          ) : null}
          {hiddenIgnoredCount > 0 ? (
            <button className="btn tiny" onClick={toggleIgnored}>
              Show ignored
            </button>
          ) : null}
          {scope !== "all" ? (
            <button className="btn tiny" onClick={() => store.setBoardFilters({ scope: "all" })}>
              Show everyone
            </button>
          ) : null}
        </div>
      ) : null}

      <div className={compact ? "board-columns compact" : "board-columns"}>
          {COLUMNS.map((column) => {
            const columnTasks = grouped.get(column.status) ?? [];
            const page = columnPage[column.status] ?? COLUMN_PAGE;
            const visible = columnTasks.slice(0, page);
            const hidden = columnTasks.length - visible.length;
            return (
              <section
                key={column.status}
                className="board-column"
                data-status={column.status}
                data-drop-active={dropStatus === column.status}
                aria-label={column.label}
                onDragEnter={(event) => {
                  if (!isBoardDrag(event.dataTransfer)) return;
                  // WebKit requires dragenter to be cancelled before the
                  // element becomes a drop target; Chromium is happy with
                  // dragover alone, but doing both is harmless there.
                  event.preventDefault();
                  setDropStatus(column.status);
                }}
                onDragOver={(event) => {
                  if (!isBoardDrag(event.dataTransfer)) return;
                  event.preventDefault();
                  event.dataTransfer.dropEffect = "move";
                  setDropStatus(column.status);
                  // Entering the column directly means the pointer is no
                  // longer over the card whose insertion line is showing.
                  setDropTarget((current) => (current && current.status !== column.status ? null : current));
                }}
                onDragLeave={(event) => {
                  if (event.currentTarget.contains(event.relatedTarget as Node | null)) return;
                  // Another column may already have claimed the hover. Only
                  // the column that currently owns it may clear it.
                  setDropStatus((current) => (current === column.status ? null : current));
                  setDropTarget((current) => (current?.status === column.status ? null : current));
                }}
                onDrop={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  if (!isBoardDrag(event.dataTransfer)) return;
                  const taskId = draggedTaskId(event.dataTransfer, draggingRef.current ?? draggingId);
                  if (taskId) moveTo(taskId, column.status, undefined, undefined, "drag");
                }}
              >
                <div className="board-column-head">
                  <span className={`board-column-dot ${column.status}`} />
                  <span className="board-column-label">{column.label}</span>
                  <span
                    className="count"
                    title={
                      (scopeHiddenByColumn.get(column.status) ?? 0) > 0
                        ? `${columnTasks.length} shown after ${activeScopeLabel}; ${scopeHiddenByColumn.get(column.status)} hidden by this view`
                        : `${columnTasks.length} in ${column.label}`
                    }
                  >
                    {columnTasks.length}
                  </span>
                  {(scopeHiddenByColumn.get(column.status) ?? 0) > 0 ? (
                    <span
                      className="board-column-hidden"
                      title={`${scopeHiddenByColumn.get(column.status)} hidden by ${activeScopeLabel}`}
                    >
                      +{scopeHiddenByColumn.get(column.status)}
                    </span>
                  ) : null}
                  <span className="grow" />
                  <button
                    className="icon-btn tiny"
                    title={`New task in ${column.label}`}
                    aria-label={`New task in ${column.label}`}
                    onClick={() => openNew(column.status)}
                  >
                    <I.IconPlus size={12} />
                  </button>
                </div>

                <div className="board-column-body">
                  {columnTasks.length === 0 ? (
                    <div className="board-column-empty">{columnEmptyMessage(column.status, column.empty)}</div>
                  ) : null}
                  {visible.map((task) => (
                    <ProjectTaskCard
                      key={task.id}
                      state={state}
                      task={task}
                      columnTasks={columnTasks}
                      dragging={draggingId === task.id}
                      dropTarget={
                        dropTarget?.taskId === task.id && draggingId !== task.id ? dropTarget.position : null
                      }
                      compact={compact}
                      onOpen={() => {
                        if (onOpenTask) onOpenTask(task);
                        else store.openProjectTask(task.id);
                      }}
                      onSpawn={() => spawn(task)}
                      onDragStart={(event) => {
                        draggingRef.current = task.id;
                        setDraggingId(task.id);
                        event.dataTransfer.effectAllowed = "move";
                        event.dataTransfer.setData(BOARD_TASK_MIME, task.id);
                        event.dataTransfer.setData("text/plain", task.id);
                      }}
                      onDragEnd={() => {
                        draggingRef.current = null;
                        setDraggingId(null);
                        setDropStatus(null);
                        setDropTarget(null);
                      }}
                      onDragOverCard={(event, position) => {
                        if (draggingRef.current === task.id || draggingId === task.id) return;
                        if (!isBoardDrag(event.dataTransfer)) return;
                        setDropTarget({ taskId: task.id, position, status: task.status });
                        setDropStatus(task.status);
                      }}
                      onDropCard={(event, position) => {
                        if (!isBoardDrag(event.dataTransfer)) return;
                        const taskId = draggedTaskId(event.dataTransfer, draggingRef.current ?? draggingId);
                        if (!taskId || taskId === task.id) return;
                        // A cross-column card drop is still a user drag; a
                        // same-column drop only changes priority, so it must
                        // not retry a worker start.
                        const trigger = store.projectTask(taskId)?.status === task.status ? "keyboard" : "drag";
                        if (position === "before") moveTo(taskId, task.status, task.id, null, trigger);
                        else moveTo(taskId, task.status, null, task.id, trigger);
                      }}
                      onMoveUp={() => move(task, -1)}
                      onMoveDown={() => move(task, 1)}
                      onMoveStatus={(direction) => moveStatus(task, direction)}
                      onToggleIgnored={() => void store.setProjectTaskIgnored(task.id, !task.ignored)}
                    />
                  ))}
                  {hidden > 0 ? (
                    <button
                      className="board-more"
                      onClick={() =>
                        setColumnPage((current) => ({ ...current, [column.status]: page + COLUMN_PAGE }))
                      }
                    >
                      Show {Math.min(COLUMN_PAGE, hidden)} more · {hidden} hidden
                    </button>
                  ) : null}
                </div>
              </section>
            );
          })}
      </div>
    </div>
  );
}
