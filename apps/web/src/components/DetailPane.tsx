import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type UIEvent,
} from "react";
import {
  changeRequestBlocker,
  changeRequestNumber,
  changeRequestReadiness,
  HARNESS_DEFAULT_MODEL,
  isChangeRequestDraft,
  parseImageOutput,
  parseAttachmentMentions,
  attachmentForMention,
  type AttachmentMention,
  type AttachmentRef,
  type ChangeRequestStatus,
  type StoredEvent,
  type WorkstreamView,
} from "@autopilot/contracts";
import { attachmentUrl, fetchChangeRequest, postCommand, relativeTime } from "../lib/api";
import {
  ACTIVITY_WINDOW_STEP,
  MAX_VISIBLE_ACTIVITY,
  MAX_VISIBLE_GROUP_EVENTS,
  hiddenActivityCount,
  tailWindow,
} from "../lib/activityWindow";
import { changeRequestNoun, mostRestrictiveChange, reviewStateDetail, reviewStateLabel, workstreamMadeNoChanges } from "../lib/change";
import { mergeWorkstreamEvents } from "../lib/events";
import { catalogForAdapter, modelSupport } from "../lib/models";
import { readyHarnesses } from "../lib/store";
import { fetchWorkstreamEventPage, prependOlderEvents } from "../lib/workstreamEvents";
import { eventLog, store, type UiState } from "../lib/store";
import { workspaceAction } from "../lib/change";
import { AttachmentError, AttachmentStrip, AttachButton, useAttachments } from "./Attachments";
import { DiffView } from "./DiffView";
import { ImageGallery } from "./ImageGallery";
import { ImagePreview } from "./ImagePreview";
import { Markdown, latestThinkingLine } from "./Markdown";
import { ModelPicker } from "./ModelPicker";
import { RunCompletedEvent, runsWithAgentAnswer } from "./RunCompleted";
import { TerminalPane } from "./TerminalPane";
import * as I from "./icons";

type Tab = "activity" | "diff" | "plan" | "terminal" | "details";

const STATUS_LABEL: Record<string, string> = {
  backlog: "Backlog",
  queued: "Queued",
  running: "Running",
  needs_action: "Needs action",
  ready_for_review: "Ready for review",
  ready_to_merge: "Ready to merge",
  done: "Merged",
  failed: "Failed",
  cancelled: "Cancelled",
};

function clock(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

/**
 * The first task row is the objective the workstream opened with, unless a user
 * message came first: an imported transcript's prompt is already a
 * user.message, and so is the message that triggered a follow-up task.
 */
export function firstTaskPromptSeq(events: StoredEvent[]): number | null {
  const task = events.find((event) => event.type === "task.created");
  if (!task) return null;
  const earlierMessage = events.find(
    (event) => event.type === "user.message" && event.seq < task.seq,
  );
  return earlierMessage ? null : task.seq;
}

function EventIcon({ type }: { type: string }) {
  if (type === "agent.thinking") return <I.IconSparkles size={14} />;
  if (type === "agent.image") return <I.IconImage size={14} />;
  if (type.startsWith("git.")) return <I.IconCommit size={14} />;
  if (type.startsWith("test.")) return <I.IconCheck size={14} />;
  if (type.startsWith("tool.")) return <I.IconTerminal size={14} />;
  if (type.startsWith("file.")) return <I.IconFile size={14} />;
  if (type.startsWith("approval") || type.startsWith("attention")) return <I.IconShield size={14} />;
  if (type === "run.completed") return <I.IconCheck size={14} />;
  if (type === "run.failed" || type === "run.stalled") return <I.IconAlert size={14} />;
  if (type === "run.progress") return <I.IconClock size={14} />;
  if (type === "workstream.integrated" || type.startsWith("change.")) return <I.IconBranch size={14} />;
  if (type === "workstream.imported") return <I.IconLayers size={14} />;
  return <I.IconChat size={14} />;
}

/**
 * One immutable event row. Memoising it is what keeps typing cheap: a new
 * event only renders itself, and the composer's local state never walks the
 * whole transcript.
 */
export const TimelineRow = memo(function TimelineRow({
  event,
  hasAnswer = false,
  asPrompt = false,
}: {
  event: StoredEvent;
  hasAnswer?: boolean;
  /** The task's opening objective, shown as the first user message. */
  asPrompt?: boolean;
}) {
  const isUserPrompt = event.type === "user.message" || asPrompt;
  return (
    <div className={`tl-item${isUserPrompt ? " tl-item-user" : ""}`}>
      <div className="tl-gutter">
        <EventIcon type={event.type} />
      </div>
      <div className="tl-content">{renderEvent(event, hasAnswer, asPrompt)}</div>
      <span className="tl-time">{clock(event.createdAt)}</span>
    </div>
  );
});

export function DetailPane({
  state,
  workstream,
  onNewTask,
}: {
  state: UiState;
  workstream: WorkstreamView | null;
  onNewTask: () => void;
}) {
  const [tab, setTab] = useState<Tab>("activity");
  const [prBusy, setPrBusy] = useState(false);
  const [prError, setPrError] = useState<string | null>(null);
  const [change, setChange] = useState<ChangeRequestStatus | null>(null);
  const [changeError, setChangeError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionNote, setActionNote] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const [archiveBusy, setArchiveBusy] = useState(false);
  const [expandedGroups, setExpandedGroups] = useState<Set<string>>(() => new Set<string>());
  const [confirmFork, setConfirmFork] = useState(false);
  const [forkBusy, setForkBusy] = useState(false);
  const [forkAdapter, setForkAdapter] = useState("");
  const [forkModel, setForkModel] = useState("");
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const allEvents = useSyncExternalStore(eventLog.subscribe, eventLog.getSnapshot);
  const workstreamId = workstream?.id ?? null;
  const hasChangeLink = Boolean(workstream?.prUrl || workstream?.prNumber != null);

  // The live log is a bounded global tail, so a quiet or older workstream can
  // fall out of it entirely. Load the newest page for the selected workstream
  // and keep older pages on the server until the user scrolls up for them.
  const [history, setHistory] = useState<StoredEvent[]>([]);
  const [historyHasOlder, setHistoryHasOlder] = useState(false);
  const [historyLoadingOlder, setHistoryLoadingOlder] = useState(false);
  const [historyVersion, setHistoryVersion] = useState(0);
  /** How much of the loaded transcript is rendered; older rows are revealed on demand. */
  const [activityLimit, setActivityLimit] = useState(MAX_VISIBLE_ACTIVITY);
  const historyRequestRef = useRef(0);
  const historyLoadingOlderRef = useRef(false);
  const stickToBottomRef = useRef(true);
  const scrollToBottomRef = useRef(true);
  const restoreScrollRef = useRef<{
    node: HTMLDivElement;
    height: number;
    top: number;
    version: number;
  } | null>(null);

  useEffect(() => {
    const requestId = ++historyRequestRef.current;
    historyLoadingOlderRef.current = false;
    restoreScrollRef.current = null;
    setHistory([]);
    setHistoryHasOlder(false);
    setHistoryLoadingOlder(false);
    setActivityLimit(MAX_VISIBLE_ACTIVITY);
    if (!workstreamId) return;

    fetchWorkstreamEventPage(workstreamId)
      .then((page) => {
        if (requestId !== historyRequestRef.current) return;
        setHistory(page.events);
        setHistoryHasOlder(page.hasMore);
        setHistoryVersion((version) => version + 1);
      })
      .catch(() => {
        if (requestId !== historyRequestRef.current) return;
        setHistory([]);
        setHistoryHasOlder(false);
        setHistoryVersion((version) => version + 1);
      });

    return () => {
      if (historyRequestRef.current === requestId) historyRequestRef.current++;
    };
  }, [workstreamId]);

  const loadOlder = useCallback(() => {
    if (!workstreamId || !historyHasOlder || historyLoadingOlderRef.current) return;
    const oldest = history[0]?.seq;
    if (oldest === undefined) return;

    const requestId = historyRequestRef.current;
    const node = scrollRef.current;
    if (node) {
      restoreScrollRef.current = {
        node,
        height: node.scrollHeight,
        top: node.scrollTop,
        version: historyVersion,
      };
    }
    historyLoadingOlderRef.current = true;
    setHistoryLoadingOlder(true);

    fetchWorkstreamEventPage(workstreamId, { before: oldest })
      .then((page) => {
        if (requestId !== historyRequestRef.current) return;
        setHistory((current) => prependOlderEvents(current, page.events));
        setHistoryHasOlder(page.hasMore);
        // An explicit "load earlier" is a request to read that page, so widen
        // the render window by what arrived instead of hiding it behind the cap.
        setActivityLimit((limit) => limit + page.events.length);
      })
      .catch(() => {
        // Keep hasMore so the button (or scrolling up again) can retry.
        restoreScrollRef.current = null;
      })
      .finally(() => {
        if (requestId !== historyRequestRef.current) return;
        historyLoadingOlderRef.current = false;
        setHistoryLoadingOlder(false);
        setHistoryVersion((version) => version + 1);
      });
  }, [workstreamId, historyHasOlder, historyVersion, history]);

  const events = useMemo(
    () => mergeWorkstreamEvents(history, allEvents, workstreamId),
    [history, allEvents, workstreamId],
  );
  const steps = useMemo(() => dedupeSteps(events), [events]);
  // The completion summary is a capped copy of the streamed answer, so only a
  // run without an answer should render it as one.
  const answeredRuns = useMemo(() => runsWithAgentAnswer(events), [events]);
  // Consecutive reasoning events are one collapsible unit. Grouping before
  // render keeps each streaming update as a cheap append instead of a new row.
  const runStreaming = workstream?.status === "running" || workstream?.status === "queued";
  const timeline = useMemo(() => condenseActivity(events, runStreaming), [events, runStreaming]);
  // A long transcript is kept in memory for paging but only the newest window is
  // mounted. This bounds React rows and, importantly, the screenshots the
  // browser decodes for inline galleries.
  const visibleTimeline = useMemo(() => tailWindow(timeline, activityLimit), [timeline, activityLimit]);
  const hiddenTimeline = hiddenActivityCount(timeline.length, visibleTimeline.length);
  const revealEarlier = () => {
    if (hiddenTimeline > 0) {
      setActivityLimit((limit) => limit + ACTIVITY_WINDOW_STEP);
      return;
    }
    void loadOlder();
  };
  // The first task is the prompt the workstream started with. Later task rows
  // are follow-ups whose text is already in a user.message.
  const firstTaskSeq = useMemo(() => firstTaskPromptSeq(events), [events]);

  const toggleGroup = (id: string) => {
    setExpandedGroups((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  // Selecting a workstream (or returning to Activity) starts at the newest
  // event. While the user reads older events, live arrivals must not yank the
  // viewport back to the bottom.
  useEffect(() => {
    if (tab !== "activity") return;
    stickToBottomRef.current = true;
    scrollToBottomRef.current = true;
    restoreScrollRef.current = null;
  }, [workstreamId, tab]);

  useLayoutEffect(() => {
    const node = scrollRef.current;
    if (!node || tab !== "activity") return;
    const restore = restoreScrollRef.current;
    if (restore && restore.node === node && restore.version !== historyVersion) {
      node.scrollTop = restore.top + Math.max(0, node.scrollHeight - restore.height);
      restoreScrollRef.current = null;
      return;
    }
    if (scrollToBottomRef.current || stickToBottomRef.current) {
      node.scrollTop = node.scrollHeight;
      scrollToBottomRef.current = false;
    }
  }, [historyVersion, events.length, tab, workstreamId]);

  const onActivityScroll = (event: UIEvent<HTMLDivElement>) => {
    if (tab !== "activity") return;
    const node = event.currentTarget;
    const distanceFromBottom = node.scrollHeight - node.scrollTop - node.clientHeight;
    stickToBottomRef.current = distanceFromBottom <= 48;
    // A short panel has no scrollbar; the explicit button is the only way to
    // ask for older events there.
    if (node.scrollHeight <= node.clientHeight + 1) return;
    if (node.scrollTop <= 64) void loadOlder();
  };

  // Action feedback belongs to the workstream that produced it, not to every
  // later status tick (a successful merge immediately changes the status).
  useEffect(() => {
    setActionError(null);
    setActionNote(null);
  }, [workstream?.id]);

  // Mergeability lives on the provider, not in the event log. Poll it while a
  // change request is selected so a review blocker or an external merge shows
  // up without reselecting the workstream, then let the server broadcast keep
  // the list and sidebar in step.
  useEffect(() => {
    let cancelled = false;
    let inFlight = false;
    if (!workstream || !hasChangeLink || workstream.status === "done" || workstream.archived) {
      setChange(workstream?.changeRequest ?? null);
      setChangeError(null);
      return;
    }

    // Show the last polled state immediately, then confirm it with a live read.
    setChange(workstream.changeRequest ?? null);
    setChangeError(null);
    const selectedId = workstream.id;

    const load = async () => {
      if (inFlight) return;
      inFlight = true;
      const result = await fetchChangeRequest(selectedId);
      inFlight = false;
      if (cancelled) return;
      if (result.ok && result.change) {
        setChange(result.change);
        setChangeError(null);
      } else {
        // Keep the last known provider state: a transient read failure must not
        // turn a blocked or merged change request back into "unknown".
        setChangeError(result.error ?? "Could not read the change request from the provider.");
      }
    };

    void load();
    const timer = window.setInterval(() => void load(), 15_000);
    const onFocus = () => void load();
    window.addEventListener("focus", onFocus);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
    };
  }, [workstream?.id, workstream?.prUrl, workstream?.prNumber, workstream?.status, workstream?.archived]);

  // The server's poll is the cross-client source of truth; apply its reading
  // when it changes so a list refresh cannot leave the detail pane behind.
  const cachedChange = workstream?.changeRequest ?? null;
  useEffect(() => {
    if (cachedChange) {
      setChange(cachedChange);
      setChangeError(null);
    }
  }, [cachedChange]);

  if (!workstream) {
    return (
      <section className="detail">
        <div className="centered">
          <div style={{ textAlign: "center" }}>
            <div style={{ marginBottom: 8, color: "var(--dim)" }}>No workstream selected</div>
            <button className="btn primary" onClick={onNewTask}>
              New task
            </button>
          </div>
        </div>
      </section>
    );
  }

  const run = workstream.latestRun;
  const importedSession = workstream.importedSession ?? null;
  const sessionAdapter = run?.adapter ?? importedSession?.adapter ?? null;
  const sessionModel = run?.model ?? importedSession?.model ?? null;
  // The fork dialog continues on a possibly different harness. The model
  // belongs to that harness, so validate it against the live catalog rather
  // than carrying an old provider's string across.
  const forkHarness = forkAdapter || sessionAdapter || "";
  const forkCatalog = catalogForAdapter(state, forkHarness);
  const forkModelState = forkModel && forkHarness ? modelSupport(forkHarness, forkModel, forkCatalog) : null;
  const forkModelBlocked = forkModelState?.state === "unsupported";
  const approval = workstream.attentions.find((a) => a.kind === "approval");
  const failure = workstream.attentions.find((a) => a.kind === "failure");

  const runActive = Boolean(run && ["running", "leased", "queued", "pending_approval"].includes(run.status));
  const archived = workstream.archived;

  const forkTranscript = async () => {
    if (forkModelBlocked) {
      setActionError(forkModelState?.message ?? "Choose a model the new harness currently reports.");
      return;
    }
    setForkBusy(true);
    setActionError(null);
    // The explicit default sentinel is qualified so the continue path keeps it
    // instead of reading it as a model belonging to another harness.
    const chosenModel =
      forkModel === HARNESS_DEFAULT_MODEL && forkHarness ? `${forkHarness}/default` : forkModel;
    const res = await postCommand("workstream.forkTranscript", {
      workstreamId: workstream.id,
      archiveSource: true,
      ...(forkAdapter ? { adapter: forkAdapter } : {}),
      ...(chosenModel.trim() ? { model: chosenModel.trim() } : {}),
    });
    setForkBusy(false);
    if (!res.ok) {
      // Keep the dialog open so the reason is visible; closing it hides the failure.
      setActionError(res.error ?? "Could not start a new workstream from this transcript.");
      return;
    }
    setConfirmFork(false);
    const next = res.result?.workstreamId;
    if (next) store.set({ selectedId: String(next) });
  };

  const setArchived = async (next: boolean) => {
    setArchiveBusy(true);
    setActionError(null);
    const res = await postCommand(next ? "workstream.archive" : "workstream.unarchive", { workstreamId: workstream.id });
    setArchiveBusy(false);
    if (!res.ok) {
      setActionError(res.error ?? "Could not update the archive.");
      return;
    }
    void store.refreshArchived();
  };

  // A change request needs a finished run to review and a provider that can
  // accept one. Everything else is explained rather than hidden.
  const providers = state.providers.filter((p) => p.available && p.capabilities.changeRequests);
  const project = state.projects.find((p) => p.id === workstream.projectId);
  // Reviewability belongs to the workstream's repository, not to the project as
  // a whole: a multi-repository project can contain local-only checkouts.
  const repoProvider = workstream.repoProvider ?? project?.provider ?? null;
  const linkedRemote =
    workstream.repoUrl === undefined ? Boolean(project?.hasRemote) : Boolean(workstream.repoUrl);
  // A local-path "remote" is the mirror itself: there is nothing to push to.
  const reviewable = linkedRemote && repoProvider !== "local";
  const projectProvider = workstream.prProvider ?? repoProvider;
  const hasReviewProvider =
    reviewable && providers.some((provider) => !projectProvider || provider.id === projectProvider);
  const changeNoun = changeRequestNoun(workstream.prProvider ?? providers[0]?.id);
  // Prefer the live read; fall back to the server's last polled state so a
  // reopened pane does not briefly claim a blocked PR is mergeable. A `change`
  // left over from the previously selected workstream is ignored by number.
  const expectedChangeNumber = changeRequestNumber(workstream.prNumber, workstream.prUrl);
  const changeMatchesWorkstream =
    change != null &&
    (expectedChangeNumber !== null
      ? change.number === expectedChangeNumber
      : Boolean(workstream.prUrl) && change.url === workstream.prUrl);
  const liveChange = mostRestrictiveChange(
    changeMatchesWorkstream ? change : null,
    workstream.changeRequest ?? null,
  );
  const mergedByProvider = Boolean(liveChange?.merged);
  const reviewLabel = reviewStateLabel(liveChange, changeNoun);
  const reviewDetail = reviewStateDetail(liveChange, changeNoun);
  const reviewableStatus = workstream.status === "ready_to_merge" || workstream.status === "ready_for_review";
  const madeNoChanges = Boolean(run) && workstreamMadeNoChanges(workstream.stats);
  const canOpenChange = !hasChangeLink && reviewableStatus && hasReviewProvider && !madeNoChanges;
  // A draft is not a merge blocker: the actionable next step is "Set ready".
  const mergeBlocker =
    hasChangeLink && reviewableStatus && liveChange && !isChangeRequestDraft(liveChange) && !liveChange.merged
      ? (changeRequestBlocker(liveChange, changeNoun) ??
        (changeRequestReadiness(liveChange) === "unknown" ? reviewDetail : null))
      : hasChangeLink && reviewableStatus && !liveChange
        ? (changeError ?? `Checking whether this ${changeNoun} can merge…`)
        : null;
  const draftNotice = isChangeRequestDraft(liveChange) ? reviewDetail : null;
  const statusLabel = reviewableStatus && madeNoChanges && !hasChangeLink
    ? "No changes"
    : reviewableStatus
    ? (reviewLabel ?? (hasChangeLink ? "Checking" : (STATUS_LABEL[workstream.status] ?? workstream.status)))
    : (STATUS_LABEL[workstream.status] ?? workstream.status);
  const reviewHint = hasChangeLink
    ? ""
    : madeNoChanges
      ? "No changes to review"
      : workstream.status !== "ready_to_merge"
      ? "Available once a run completes"
      : !reviewable
        ? "No review remote — this repo integrates locally"
        : "No review provider configured";

  const primaryAction = workspaceAction({
    status: workstream.status,
    archived,
    hasApproval: Boolean(approval),
    hasFailure: Boolean(failure),
    hasRun: Boolean(run),
    hasChangeLink,
    change: liveChange,
    changeError,
    noun: changeNoun,
    hasReviewProvider,
    canOpenChange,
    madeNoChanges,
  });

  const action = async () => {
    if (!primaryAction || primaryAction.disabled || actionBusy) {
      if (primaryAction?.title && !primaryAction.disabled) setActionError(primaryAction.title);
      return;
    }
    setActionError(null);
    setActionNote(null);
    setActionBusy(true);
    try {
      switch (primaryAction.kind) {
        case "approve": {
          if (!approval?.approvalId) {
            setActionError("The approval is no longer available.");
            return;
          }
          const res = await postCommand("approval.resolve", {
            approvalId: approval.approvalId,
            decision: "approved",
          });
          if (!res.ok) setActionError(res.error ?? "Could not resolve the approval.");
          return;
        }
        case "cancel": {
          if (!run) return;
          const res = await postCommand("run.cancel", { runId: run.id });
          if (!res.ok) setActionError(res.error ?? "Could not cancel the run.");
          return;
        }
        case "retry": {
          if (!run) return;
          const res = await postCommand("task.retry", { runId: run.id });
          if (!res.ok) setActionError(res.error ?? "Could not retry the run.");
          return;
        }
        case "mark-ready": {
          const res = await postCommand("workstream.markReady", { workstreamId: workstream.id });
          if (!res.ok) {
            setActionError(res.error ?? `Could not mark the ${changeNoun} ready.`);
            return;
          }
          setActionNote(res.result?.message ?? `Marked the ${changeNoun} ready for review.`);
          void store.refreshSnapshot();
          const refreshed = await fetchChangeRequest(workstream.id);
          if (refreshed.ok && refreshed.change) setChange(refreshed.change);
          return;
        }
        case "fix-conflicts": {
          const res = await postCommand("workstream.fixConflicts", { workstreamId: workstream.id });
          if (!res.ok) {
            setActionError(res.error ?? "Could not start a conflict-resolution run.");
            return;
          }
          setActionNote(
            res.result?.queued
              ? `Queued a run to resolve the conflict with ${workstream.baseBranch}.`
              : `Started a run to resolve the conflict with ${workstream.baseBranch}.`,
          );
          void store.refreshSnapshot();
          return;
        }
        case "open-change": {
          const res = await postCommand("workstream.openChange", { workstreamId: workstream.id });
          if (!res.ok) {
            setActionError(res.error ?? `Could not open the ${changeNoun}.`);
            return;
          }
          setActionNote(`Opened the ${changeNoun}.`);
          void store.refreshSnapshot();
          const refreshed = await fetchChangeRequest(workstream.id);
          if (refreshed.ok && refreshed.change) setChange(refreshed.change);
          return;
        }
        case "sync-merged":
        case "merge": {
          const res = await postCommand("workstream.integrate", { workstreamId: workstream.id });
          if (!res.ok) {
            setActionError(res.error ?? "Integration failed.");
            // Re-read mergeability so a provider conflict disables the action
            // immediately rather than waiting for the next poll.
            const refreshed = await fetchChangeRequest(workstream.id);
            if (refreshed.ok && refreshed.change) setChange(refreshed.change);
            return;
          }
          setActionNote(
            mergedByProvider || primaryAction.kind === "sync-merged"
              ? `Synced local ${workstream.baseBranch} from the merged ${changeNoun}.`
              : `Merged into ${workstream.baseBranch}.`,
          );
          void store.refreshSnapshot();
          const refreshed = await fetchChangeRequest(workstream.id);
          if (refreshed.ok && refreshed.change) setChange(refreshed.change);
          return;
        }
      }
    } finally {
      setActionBusy(false);
    }
  };

  const actionLabel = primaryAction ? (actionBusy ? `${primaryAction.label}…` : primaryAction.label) : null;
  const actionDisabled = Boolean(primaryAction?.disabled) || actionBusy;

  return (
    <section className="detail">
      <div className="detail-head">
        <div className="detail-title-row">
          <div style={{ flex: 1, minWidth: 0 }}>
            <div className="detail-title">{workstream.title}</div>
            <div className="detail-sub">
              <span className={`pill ${workstream.status}`}>{statusLabel}</span>
              {archived && <span className="pill archived">Archived</span>}
              <span className="sep">
                <span className="mono">{workstream.branch}</span>
              </span>
              {sessionAdapter && (
                <span className="sep">
                  {sessionAdapter} / {sessionModel ?? "default model"}
                  {!run && importedSession ? " · from Conductor" : ""}
                </span>
              )}
              {(workstream.stats.filesChanged > 0 || workstream.stats.testsPassed > 0) && (
                <span className="sep">
                  {workstream.stats.filesChanged} files{" "}
                  <span style={{ color: "var(--green)" }}>+{workstream.stats.additions}</span>{" "}
                  <span style={{ color: "var(--red)" }}>−{workstream.stats.deletions}</span>
                </span>
              )}
              {workstream.stats.testsPassed + workstream.stats.testsFailed > 0 && (
                <span className="sep">
                  {workstream.stats.testsPassed} passed
                  {workstream.stats.testsFailed > 0 ? `, ${workstream.stats.testsFailed} failed` : ""}
                </span>
              )}
            </div>
          </div>
          {archived ? (
            <button
              className="btn"
              disabled={archiveBusy}
              title="Restore to the normal lists"
              onClick={() => void setArchived(false)}
            >
              <I.IconRestore size={13} />
              {archiveBusy ? "Restoring…" : "Restore"}
            </button>
          ) : (
            <button
              className="btn"
              disabled={archiveBusy}
              title="Hide this workstream and its branch from the lists — history is kept"
              onClick={() => void setArchived(true)}
            >
              <I.IconArchive size={13} />
              {archiveBusy ? "Archiving…" : "Archive"}
            </button>
          )}
          {!runActive && !archived && (
            <button
              className="btn"
              title="Start a new workstream seeded with this workstream's transcript — use it when the harness session can no longer be resumed."
              onClick={() => {
                setForkAdapter(String(sessionAdapter ?? ""));
                setForkModel(String(sessionModel ?? HARNESS_DEFAULT_MODEL));
                setConfirmFork(true);
              }}
            >
              Continue in new workstream
            </button>
          )}
          {actionLabel && (
            <button
              className="btn primary"
              disabled={actionDisabled}
              title={primaryAction?.title ?? mergeBlocker ?? undefined}
              onClick={() => void action()}
            >
              {actionLabel}
            </button>
          )}
        </div>

        {actionError && (
          <div className="banner detail-head-banner">
            <I.IconAlert size={15} />
            <span style={{ flex: 1 }}>{actionError}</span>
          </div>
        )}
        {!actionError && actionNote && (
          <div className="banner neutral detail-head-banner">
            <I.IconCheck size={15} />
            <span style={{ flex: 1 }}>{actionNote}</span>
          </div>
        )}
        {!actionError && !actionNote && madeNoChanges && reviewableStatus && !hasChangeLink && !archived && (
          <div className="banner neutral detail-head-banner">
            <span style={{ flex: 1 }}>
              The last run made no changes, so there is nothing to review. Archive the workstream when you are done
              with it.
            </span>
          </div>
        )}

        <div className="tabs-strip">
          {(["activity", "diff", "plan", "terminal", "details"] as Tab[]).map((t) => (
            <button key={t} data-active={tab === t} onClick={() => setTab(t)}>
              {t === "activity"
                ? "Activity"
                : t === "diff"
                  ? "Changes"
                  : t === "plan"
                    ? "Plan"
                    : t === "terminal"
                      ? "Terminal"
                      : "Details"}
            </button>
          ))}
        </div>
      </div>

      <div
        className={tab === "terminal" ? "detail-body terminal-body" : "detail-body"}
        ref={scrollRef}
        onScroll={onActivityScroll}
      >
        {archived && (
          <div className="banner neutral">
            <I.IconArchive size={15} />
            <span style={{ flex: 1 }}>
              This workstream is archived. It is hidden from the lists and its branch is kept in the repository.
            </span>
            <button className="btn tiny" disabled={archiveBusy} onClick={() => void setArchived(false)}>
              Restore
            </button>
          </div>
        )}


        {!actionError && !actionNote && mergedByProvider && workstream.status === "ready_to_merge" && reviewDetail && (
          <div className="banner neutral">
            <I.IconBranch size={15} />
            <span style={{ flex: 1 }}>{reviewDetail}</span>
          </div>
        )}

        {!actionError && !actionNote && draftNotice && (
          <div className="banner neutral">
            <I.IconBranch size={15} />
            <span style={{ flex: 1 }}>{draftNotice}</span>
          </div>
        )}

        {!actionError && mergeBlocker && (
          <div className="banner">
            <I.IconAlert size={15} />
            <span style={{ flex: 1 }}>{mergeBlocker}</span>
          </div>
        )}

        {!actionError &&
          !mergeBlocker &&
          changeError &&
          (workstream.status === "ready_to_merge" || workstream.status === "ready_for_review") && (
            <div className="banner">
              <I.IconAlert size={15} />
              <span style={{ flex: 1 }}>{changeError}</span>
            </div>
          )}

        {confirmFork && (
          <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && setConfirmFork(false)}>
            <div className="modal fork-modal">
              <div className="modal-head">
                <strong>Continue in a new workstream</strong>
              </div>
              <div className="modal-body">
                <p className="fork-note">
                  This workstream is closed and a new one opens with its transcript as the starting brief. Pick a
                  different harness or model if that is what failed.
                </p>
                <label className="fork-field">
                  <span>Harness</span>
                  <select
                    value={forkAdapter}
                    onChange={(e) => {
                      setForkAdapter(e.target.value);
                      // The model string belongs to the previous harness.
                      setForkModel(HARNESS_DEFAULT_MODEL);
                    }}
                  >
                    <option value="">Same as this run{run?.adapter ? ` (${run.adapter})` : ""}</option>
                    {readyHarnesses(state).map((harness) => (
                      <option key={harness.id} value={harness.adapter}>
                        {harness.name}
                        {harness.version ? ` v${harness.version}` : ""}
                      </option>
                    ))}
                    <option value="scripted">Scripted (deterministic)</option>
                  </select>
                </label>
                <div className="fork-field">
                  <ModelPicker
                    adapter={forkHarness}
                    catalog={forkCatalog}
                    value={forkModel}
                    label="Model"
                    disabled={!forkHarness}
                    onChange={setForkModel}
                    onRefresh={() => (forkHarness ? store.refreshHarnessModels(forkHarness) : store.refreshHarnesses())}
                  />
                </div>
                {actionError && <div className="error-text">{actionError}</div>}
              </div>
              <div className="modal-foot">
                <button className="btn" onClick={() => setConfirmFork(false)}>
                  Cancel
                </button>
                <button
                  className="btn primary"
                  disabled={forkBusy || forkModelBlocked}
                  onClick={() => void forkTranscript()}
                >
                  {forkBusy ? "Opening…" : "Continue"}
                </button>
              </div>
            </div>
          </div>
        )}

        {!archived && (run?.status === "failed" || run?.status === "stalled") && !confirmFork && (
          <div className="banner">
            <I.IconAlert size={15} />
            <span style={{ flex: 1 }}>
              <strong>This run stopped.</strong> If the harness session cannot be resumed, continue in a new
              workstream seeded with this one's transcript.
            </span>
            <button
              className="btn tiny"
              onClick={() => {
                setForkAdapter(String(sessionAdapter ?? ""));
                setForkModel(String(sessionModel ?? HARNESS_DEFAULT_MODEL));
                setConfirmFork(true);
              }}
            >
              Continue in new workstream
            </button>
          </div>
        )}

        {!archived && workstream.status === "needs_action" && approval && (
          <div className="banner">
            <I.IconShield size={15} />
            <span style={{ flex: 1 }}>
              <strong>Approval required.</strong> {approval.detail || approval.title}
            </span>
            <button className="btn tiny primary" onClick={() => void postCommand("approval.resolve", { approvalId: approval.approvalId!, decision: "approved" })}>
              Approve
            </button>
            <button className="btn tiny danger" onClick={() => void postCommand("approval.resolve", { approvalId: approval.approvalId!, decision: "denied" })}>
              Deny
            </button>
          </div>
        )}

        {tab === "activity" && (
          <div className="timeline">
            {(hiddenTimeline > 0 || historyHasOlder || historyLoadingOlder) && (
              <button
                className="timeline-older"
                disabled={historyLoadingOlder && hiddenTimeline === 0}
                onClick={revealEarlier}
                title={
                  hiddenTimeline > 0
                    ? "Render the next older part of this transcript"
                    : "Fetch the previous page of this workstream's event history"
                }
              >
                {hiddenTimeline > 0
                  ? `Show ${Math.min(ACTIVITY_WINDOW_STEP, hiddenTimeline)} earlier`
                  : historyLoadingOlder
                    ? "Loading earlier activity…"
                    : "Load earlier activity"}
              </button>
            )}
            {events.length === 0 && <div className="hint">Waiting for the first event…</div>}
            {visibleTimeline.map((item) =>
              item.kind === "event" ? (
                <TimelineRow
                  key={item.event.seq}
                  event={item.event}
                  asPrompt={item.event.seq === firstTaskSeq}
                  hasAnswer={
                    item.event.type === "run.completed" && item.event.runId
                      ? answeredRuns.has(item.event.runId)
                      : false
                  }
                />
              ) : (
                <ActivityGroupRow
                  key={item.id}
                  group={item}
                  open={item.live || expandedGroups.has(item.id)}
                  onToggle={() => (item.live ? undefined : toggleGroup(item.id))}
                />
              ),
            )}
          </div>
        )}

        {tab === "diff" && (
          <DiffView runId={run?.id ?? null} workstreamId={workstream.id} patchKey={workstream.updatedAt} />
        )}

        {tab === "terminal" && <TerminalPane workstreamId={workstream.id} />}

        {tab === "plan" && (
          <div>
            {steps.length === 0 && <div className="hint">No plan recorded yet — the adapter reports steps as it works.</div>}
            {steps.map((step) => {
              const done = workstream.status === "ready_to_merge" || workstream.status === "done" || step.index < (workstream.stats.stepsDone ?? 0);
              return (
                <div key={step.index} className={`plan-step ${done ? "done" : ""}`}>
                  <span className="plan-num">{done ? "✓" : step.index}</span>
                  <span className="plan-text">{step.message}</span>
                </div>
              );
            })}
            <div style={{ marginTop: 16 }} className="hint">
              {workstream.stats.stepsDone} of {workstream.stats.stepsTotal || "?"} steps reported complete.
            </div>
          </div>
        )}

        {tab === "details" && (
          <dl className="kv">
            <dt>Workstream</dt>
            <dd>{workstream.id}</dd>
            <dt>Project</dt>
            <dd>{state.projects.find((p) => p.id === workstream.projectId)?.name ?? workstream.projectId}</dd>
            <dt>Repository</dt>
            <dd>
              {workstream.repoName ? <span>{workstream.repoName}</span> : null}
              {workstream.repoName && workstream.repoUrl ? " · " : null}
              {workstream.repoUrl ? (
                <a href={workstream.repoUrl} target="_blank" rel="noreferrer" className="pr-link">
                  {workstream.repoUrl} ↗
                </a>
              ) : workstream.repoName ? null : (
                "—"
              )}
            </dd>
            <dt>Source</dt>
            <dd>{workstream.source === "conductor" ? "Imported from Conductor" : "Autopilot"}</dd>
            <dt>Branch</dt>
            <dd>{workstream.branch}</dd>
            <dt>Base</dt>
            <dd>{workstream.baseBranch}</dd>
            <dt>Run</dt>
            <dd>{run?.id ?? "—"}</dd>
            <dt>Adapter</dt>
            <dd>{sessionAdapter ?? "—"}</dd>
            <dt>Model</dt>
            <dd>{sessionModel ?? "—"}</dd>
            {importedSession && (
              <>
                <dt>Imported session</dt>
                <dd>
                  {importedSession.harness}
                  {importedSession.sessionId ? ` · ${importedSession.sessionId}` : ""}
                </dd>
              </>
            )}
            <dt>Runtime</dt>
            <dd>{run?.runtimeId ?? "—"}</dd>
            <dt>Worktree</dt>
            <dd>{run?.worktreePath ?? "—"}</dd>
            <dt>Attempts</dt>
            <dd>{workstream.runCount}</dd>
            <dt>Created</dt>
            <dd>{relativeTime(workstream.createdAt)}</dd>

            <dt>Review</dt>
            <dd>
              {workstream.prUrl ? (
                <a href={workstream.prUrl} target="_blank" rel="noreferrer" className="pr-link">
                  {workstream.prProvider === "gitlab" ? "Merge request" : "Pull request"}
                  {workstream.prNumber ? ` #${workstream.prNumber}` : ""} ↗
                </a>
              ) : canOpenChange ? (
                <button
                  className="btn"
                  disabled={prBusy}
                  onClick={async () => {
                    setPrBusy(true);
                    setPrError(null);
                    const res = await postCommand("workstream.openChange", { workstreamId: workstream.id });
                    setPrBusy(false);
                    if (!res.ok) setPrError(res.error ?? "Could not open the change request.");
                  }}
                >
                  {prBusy ? "Opening…" : `Open ${changeNoun}`}
                </button>
              ) : (
                <span className="hint">{reviewHint}</span>
              )}
            </dd>

            <dt>Providers</dt>
            <dd>
              {state.providers.length === 0
                ? "—"
                : state.providers.map((p) => (
                    <div key={p.id} className="provider-line">
                      <span className={`status-dot ${p.available ? "green" : "dim"}`} style={{ marginTop: 0 }} />
                      <span>{p.label}</span>
                      <span className="hint">{p.available ? (p.account ?? "available") : p.detail}</span>
                    </div>
                  ))}
            </dd>

            {prError && (
              <dd style={{ gridColumn: "1 / -1" }}>
                <span className="error-text">{prError}</span>
              </dd>
            )}
          </dl>
        )}
      </div>

      {/* Chat is the steering surface: one message = one turn, since the
          harness CLIs are one-shot rather than interactive. Archived work is
          read-only until it is restored. Composer owns its draft state so a
          keystroke does not re-render the transcript above. */}
      {!archived && <Composer workstreamId={workstream.id} runActive={runActive} />}
    </section>
  );
}

type TimelineItem =
  | { kind: "event"; event: StoredEvent }
  | { kind: "thinking"; events: StoredEvent[] };

function groupTimeline(events: StoredEvent[]): TimelineItem[] {
  const items: TimelineItem[] = [];
  for (const event of events) {
    if (event.type === "agent.thinking") {
      const previous = items[items.length - 1];
      if (previous?.kind === "thinking" && previous.events[0]?.runId === event.runId) {
        previous.events.push(event);
      } else {
        items.push({ kind: "thinking", events: [event] });
      }
      continue;
    }
    items.push({ kind: "event", event });
  }
  return items;
}

/**
 * Reasoning is scratchpad context, not the answer. It stays collapsed to its
 * latest line by default and expands in place; consecutive thinking events
 * share one block so a streamed chain does not flood the timeline.
 */
function ThinkingBlock({ events }: { events: StoredEvent[] }) {
  const [open, setOpen] = useState(false);
  const text = events
    .map((event) => String((event.payload as Record<string, unknown>).text ?? ""))
    .filter((part) => part.trim())
    .join("\n");
  const latest = latestThinkingLine(text);
  const last = events[events.length - 1];

  return (
    <div className="tl-item thinking-item">
      <div className="tl-gutter">
        <I.IconSparkles size={14} />
      </div>
      <div className="tl-content">
        <div className="thinking">
          <button
            type="button"
            className="thinking-head"
            data-open={open}
            aria-expanded={open}
            title={open ? "Collapse thinking" : "Expand thinking"}
            onClick={() => setOpen((value) => !value)}
          >
            <I.IconChevronRight size={12} className="thinking-chevron" />
            <span className="thinking-label">Thinking</span>
            <span className="thinking-latest">{latest || "Reasoning…"}</span>
            {events.length > 1 && <span className="thinking-count">{events.length}</span>}
          </button>
          {open && (
            <div className="thinking-body">
              <Markdown text={text} />
            </div>
          )}
        </div>
      </div>
      <span className="tl-time">{last ? clock(last.createdAt) : ""}</span>
    </div>
  );
}

function Composer({ workstreamId, runActive }: { workstreamId: string; runActive: boolean }) {
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [sendNote, setSendNote] = useState<string | null>(null);
  const attachments = useAttachments();

  const send = async (interrupt = false) => {
    const text = draft.trim();
    if ((!text && attachments.items.length === 0) || sending) return;
    setSending(true);
    setSendNote(null);
    const res = await postCommand("workstream.message", {
      workstreamId,
      text,
      attachments: attachments.payload(),
      interrupt,
    });
    setSending(false);
    if (!res.ok) {
      setSendNote(res.error ?? "Could not send");
      return;
    }
    setDraft("");
    attachments.clear();
    setSendNote(
      res.result?.interrupted
        ? "Interrupting this turn — your message becomes the next one, and any work already done is kept."
        : res.result?.queued
          ? "Queued — the agent picks this up when the current turn ends."
          : res.result?.requiresApproval
            ? "Sent — this follow-up needs your approval before it starts."
            : null,
    );
  };

  return (
    <div className={`composer ${attachments.dragging ? "drop-active" : ""}`} {...attachments.dropProps}>
      <AttachmentStrip items={attachments.items} onRemove={attachments.remove} />
      <textarea
        value={draft}
        placeholder={runActive ? "Steer this run — sent when the current turn ends…" : "Message the agent…"}
        rows={2}
        onChange={(e) => setDraft(e.target.value)}
        onPaste={attachments.onPaste}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            void send();
          }
        }}
      />
      <AttachmentError message={attachments.error} />
      <div className="composer-actions">
        {sendNote && <span className="hint">{sendNote}</span>}
        {attachments.dragging && <span className="hint">Drop images to attach</span>}
        <span className="grow" />
        <AttachButton
          inputRef={attachments.inputRef}
          onFiles={(files) => void attachments.add(files)}
          onPick={attachments.openPicker}
        />
        {runActive && (
          <button
            className="btn"
            title="Stop the current turn and apply this message now. Work already done is committed first."
            disabled={sending || (!draft.trim() && attachments.items.length === 0)}
            onClick={() => void send(true)}
          >
            Send now
          </button>
        )}
        <button
          className="btn primary"
          disabled={sending || (!draft.trim() && attachments.items.length === 0)}
          onClick={() => void send(false)}
        >
          {sending ? "Sending…" : runActive ? "Queue" : "Send"}
        </button>
      </div>
    </div>
  );
}

function dedupeSteps(events: StoredEvent[]): Array<{ index: number; message: string }> {
  const seen = new Map<number, string>();
  for (const event of events) {
    if (event.type !== "run.progress") continue;
    const payload = event.payload as Record<string, any>;
    const step = Number(payload.step ?? 0);
    if (!step) continue;
    seen.set(step, String(payload.message ?? ""));
  }
  return [...seen.entries()]
    .sort((a, b) => a[0] - b[0])
    .map(([index, message]) => ({ index, message }));
}

/** Images recorded with a task or a user message, served by attachment id. */
function EventAttachments({
  attachments,
  indexes,
  onOpen,
}: {
  attachments?: AttachmentRef[];
  /** Index in the full message gallery, when some images are mentioned inline. */
  indexes?: number[];
  onOpen: (index: number) => void;
}) {
  if (!attachments?.length) return null;
  return (
    <div className="event-attachments">
      {attachments.map((attachment, localIndex) => (
        <button
          key={attachment.id}
          type="button"
          className="event-attachment-open"
          onClick={(event) => {
            event.stopPropagation();
            onOpen(indexes?.[localIndex] ?? localIndex);
          }}
          onKeyDown={(event) => event.stopPropagation()}
          title={`${attachment.name} (${attachment.mimeType})`}
          aria-label={`Preview ${attachment.name}`}
        >
          <img src={attachmentUrl(attachment.id)} alt={attachment.name} loading="lazy" />
        </button>
      ))}
    </div>
  );
}

/**
 * An inline `@⟦name⟧` prompt mention.
 *
 * Conductor writes this marker where an image would appear. When the image was
 * imported too, the chip is a thumbnail that opens the viewer; when the file is
 * gone, it still shows the filename instead of raw punctuation.
 */
function AttachmentMentionChip({
  mention,
  attachment,
  onOpen,
}: {
  mention: AttachmentMention;
  attachment: AttachmentRef | null;
  onOpen?: () => void;
}) {
  const content = (
    <>
      {attachment ? (
        <img src={attachmentUrl(attachment.id)} alt="" loading="lazy" />
      ) : (
        <I.IconImage size={12} />
      )}
      <span>{mention.name}</span>
    </>
  );
  if (!attachment) {
    return (
      <span
        className="attachment-mention missing"
        title={`${mention.name} is referenced here but its image is not available`}
      >
        {content}
      </span>
    );
  }
  return (
    <button
      type="button"
      className="attachment-mention"
      title={`Preview ${attachment.name}`}
      onClick={(event) => {
        event.stopPropagation();
        onOpen?.();
      }}
      onKeyDown={(event) => event.stopPropagation()}
    >
      {content}
    </button>
  );
}


type ActivityItem =
  | { kind: "event"; event: StoredEvent }
  | { kind: "group"; id: string; events: StoredEvent[]; live: boolean };

type ActivityGroup = Extract<ActivityItem, { kind: "group" }>;

/**
 * Events the model emits *while* it works, rather than things it has to say.
 *
 * These are folded into one burst so a long run reads as a single changing
 * line. A message, an approval, or a terminal event ends the burst: it either
 * needs the user or is the model's answer, so it must not scroll away.
 */
const ACTIVITY_EVENT_TYPES = new Set([
  "run.progress",
  // Emitted by harnesses that surface reasoning; older branches simply never
  // see this type, but it belongs on the rolling line when it does arrive.
  "agent.thinking",
  "tool.call",
  "file.changed",
  "git.commit",
  "test.result",
]);

function isActivityEvent(event: StoredEvent): boolean {
  return ACTIVITY_EVENT_TYPES.has(event.type);
}

function condenseActivity(events: StoredEvent[], runStreaming: boolean): ActivityItem[] {
  const items: ActivityItem[] = [];
  let group: ActivityGroup | null = null;

  for (const event of events) {
    if (!isActivityEvent(event)) {
      group = null;
      items.push({ kind: "event", event });
      continue;
    }

    if (!group) {
      group = {
        kind: "group",
        // Pinned to the first event so expanding the burst survives every new
        // event appended to it.
        id: `activity:${event.runId ?? "none"}:${event.seq}`,
        events: [],
        live: false,
      };
      items.push(group);
    }
    group.events.push(event);
  }

  // Only the trailing burst is still happening. Earlier bursts were ended by a
  // message or lifecycle event and are finished for good.
  if (group && runStreaming) group.live = true;
  return items;
}

// Memoised so a streaming run only re-renders the rows that changed.

function ActivityGroupRow({
  group,
  open,
  onToggle,
}: {
  group: ActivityGroup;
  open: boolean;
  onToggle: () => void;
}) {
  const first = group.events[0];
  const last = group.events[group.events.length - 1];
  const span = formatDuration(first.createdAt, last.createdAt);
  const summary = group.live ? "" : summarizeActivity(group.events);
  const visibleEvents = tailWindow(group.events, MAX_VISIBLE_GROUP_EVENTS);
  const hiddenEvents = hiddenActivityCount(group.events.length, visibleEvents.length);

  return (
    <div className="activity-group" data-live={group.live ? "true" : "false"}>
      <button
        type="button"
        className="activity-summary"
        aria-expanded={open}
        title={open ? "Hide full activity" : "Show full activity"}
        onClick={onToggle}
      >
        <span className="activity-chev" data-open={open}>
          <I.IconChevronRight size={12} />
        </span>
        <span className="activity-glyph">
          {group.live ? (
            <span className="activity-running">
              <I.IconRunning size={13} />
            </span>
          ) : (
            <I.IconLayers size={13} />
          )}
        </span>
        <span className="activity-text">
          {group.live ? (
            <>
              <span className="activity-latest">{latestActivity(last)}</span>
              <span className="activity-meta">{countLabel(activityCount(group.events))}</span>
            </>
          ) : (
            <span className="activity-latest">{summary}</span>
          )}
        </span>
        <span className="activity-time">{span}</span>
      </button>

      {open && (
        <div className="activity-rows">
          {hiddenEvents > 0 && (
            <div className="hint">
              {hiddenEvents} earlier action{hiddenEvents === 1 ? "" : "s"} not shown to keep this run light.
            </div>
          )}
          {visibleEvents.map((event) => (
            <TimelineRow key={event.seq} event={event} />
          ))}
        </div>
      )}
    </div>
  );
}

function countLabel(count: number): string {
  return `${count} action${count === 1 ? "" : "s"}`;
}

/**
 * Streamed reasoning arrives as many small events. They are one thing the model
 * did, not one per delta, so the burst is counted as a single action.
 */
function activityCount(events: StoredEvent[]): number {
  let count = 0;
  let thinking = false;
  for (const event of events) {
    if (event.type === "agent.thinking") thinking = true;
    else count += 1;
  }
  return count + (thinking ? 1 : 0);
}

function summarizeActivity(events: StoredEvent[]): string {
  // A file can be reported when it is written and again when it is committed;
  // count paths rather than events so the summary does not inflate the change.
  const files = new Set<string>();
  let commits = 0;
  let tests = 0;
  let failedTests = 0;

  for (const event of events) {
    const payload = event.payload as Record<string, any>;
    if (event.type === "file.changed") {
      const file = String(payload.path ?? "").trim();
      if (file) files.add(file);
    } else if (event.type === "git.commit") commits += 1;
    else if (event.type === "test.result") {
      tests += 1;
      if (payload.status === "failed") failedTests += 1;
    }
  }

  const parts = [countLabel(activityCount(events))];
  if (files.size > 0) parts.push(`${files.size} file${files.size === 1 ? "" : "s"}`);
  if (commits > 0) parts.push(`${commits} commit${commits === 1 ? "" : "s"}`);
  if (tests > 0) {
    parts.push(
      failedTests > 0
        ? `${tests} test${tests === 1 ? "" : "s"}, ${failedTests} failed`
        : `${tests} test${tests === 1 ? "" : "s"} passed`,
    );
  }
  return parts.join(" · ");
}

/** One short label for the rolling line: the thing happening right now. */
function latestActivity(event: StoredEvent): string {
  const payload = event.payload as Record<string, any>;

  switch (event.type) {
    case "tool.call": {
      const output = String(payload.output ?? "");
      const lines = output ? output.split("\n").length : 0;
      const suffix = lines ? ` · ${lines} lines` : "";
      return `${payload.ok === false ? "Failed " : ""}${String(payload.name ?? "tool")}${suffix}`;
    }
    case "run.progress":
      return String(payload.message ?? "Working");
    case "agent.thinking":
      return latestThinkingLine(String(payload.text ?? ""));
    case "file.changed":
      return `${String(payload.path ?? "file")} +${payload.additions ?? 0} −${payload.deletions ?? 0}`;
    case "git.commit":
      return `Committed ${String(payload.sha ?? "").slice(0, 7)} · ${String(payload.subject ?? "")}`;
    case "test.result":
      return `${String(payload.name ?? "tests")} ${String(payload.status ?? "")}`;
    default:
      return event.type;
  }
}

/** A reasoning blob can be several paragraphs; the live line wants its tail. */

function formatDuration(from: string, to: string): string {
  const start = new Date(from).getTime();
  const end = new Date(to).getTime();
  if (!Number.isFinite(start) || !Number.isFinite(end) || end <= start) return "";
  const seconds = Math.max(1, Math.round((end - start) / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  if (minutes < 60) return rest ? `${minutes}m ${rest}s` : `${minutes}m`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

/**
 * A prompt from the user, or the task objective that started the workstream.
 * Both use the same right-aligned bubble so the transcript reads as a
 * conversation rather than two kinds of status lines.
 *
 * Images named with `@⟦…⟧(attachment:…)` render inline where the user wrote
 * them. Everything else stays in the thumbnail row, so an image is never shown
 * twice.
 */
function UserMessage({ text, attachments }: { text: string; attachments?: AttachmentRef[] }) {
  const [previewIndex, setPreviewIndex] = useState<number | null>(null);
  const images = attachments ?? [];
  const referenced = new Set<string>();
  for (const mention of parseAttachmentMentions(text)) {
    const attachment = attachmentForMention(mention, images);
    if (attachment) referenced.add(attachment.id);
  }
  const rest = images
    .map((attachment, index) => ({ attachment, index }))
    .filter(({ attachment }) => !referenced.has(attachment.id));

  const renderMention = (mention: AttachmentMention) => {
    const attachment = attachmentForMention(mention, images);
    const index = attachment ? images.findIndex((image) => image.id === attachment.id) : -1;
    return (
      <AttachmentMentionChip
        mention={mention}
        attachment={attachment}
        onOpen={index >= 0 ? () => setPreviewIndex(index) : undefined}
      />
    );
  };

  return (
    <div className="msg user-msg">
      <Markdown text={text} renderMention={renderMention} />
      <EventAttachments
        attachments={rest.map((item) => item.attachment)}
        indexes={rest.map((item) => item.index)}
        onOpen={setPreviewIndex}
      />
      <ImagePreview
        images={images}
        index={previewIndex}
        onClose={() => setPreviewIndex(null)}
        onIndexChange={setPreviewIndex}
      />
    </div>
  );
}

function taskPromptText(payload: Record<string, any>): string {
  return String(payload.objective ?? "").trim() || String(payload.title ?? "").trim();
}

function renderEvent(event: StoredEvent, hasAnswer = false, asPrompt = false) {
  const p = event.payload as Record<string, any>;

  switch (event.type) {
    case "workstream.created":
      return (
        <div className="event-line">
                    <span>
            Workstream created on <span className="mono">{p.branch}</span>
          </span>
        </div>
      );
    case "workstream.imported":
      return (
        <div className="event-line">
          <span>
            Imported from <span className="mono">{String(p.source)}</span> workspace{" "}
            <span className="mono">{String(p.workspaceName || p.workspaceId)}</span> on{" "}
            <span className="mono">{String(p.branch)}</span>
            {p.state ? <span style={{ color: "var(--faint)" }}> · state: {String(p.state)}</span> : null}
          </span>
        </div>
      );
    case "task.created": {
      // The opening objective is the first thing in the session, so it reads as
      // the user's prompt. Continuation tasks are already covered by the
      // user.message that triggered them.
      const prompt = taskPromptText(p);
      if (asPrompt && prompt) {
        return <UserMessage text={prompt} attachments={p.attachments} />;
      }
      return (
        <div className="event-line">
                    <span>
            Task created <span style={{ color: "var(--faint)" }}>· {p.risk} risk</span>
          </span>
        </div>
      );
    }
    case "routing.decided":
      return (
        <div className="event-line">
                    <span>
            Routed to <span className="mono">{p.adapter}</span> / <span className="mono">{p.model}</span>
          </span>
        </div>
      );
    case "run.queued":
      return (
        <div className="event-line">
                    <span>Run queued (attempt {p.attempt})</span>
        </div>
      );
    case "run.leased":
      return (
        <div className="event-line">
                    <span>
            Leased to <span className="mono">{p.runtimeId}</span> · epoch {p.epoch}
          </span>
        </div>
      );
    case "run.started":
      return (
        <div className="event-line">
                    <span>Run started</span>
        </div>
      );
    case "run.progress":
      return (
        <div className="progress-line">
                    <span>{p.message}</span>
          {typeof p.step === "number" && typeof p.total === "number" && (
            <>
              <span className="progress-bar">
                <span style={{ width: `${Math.min(100, (p.step / p.total) * 100)}%` }} />
              </span>
              <span className="mono">
                {p.step}/{p.total}
              </span>
            </>
          )}
        </div>
      );
    case "agent.message":
      return (
        <div className="msg agent-answer">
          <Markdown text={String(p.text ?? "")} />
        </div>
      );
    case "agent.thinking":
      // Thinking is normally grouped before it reaches here; this keeps a
      // malformed or ungrouped event readable rather than dropping it.
      return (
        <div className="msg thinking-fallback">
          <Markdown text={String(p.text ?? "")} />
        </div>
      );
    case "agent.image": {
      const image = parseImageOutput(p.image);
      // A published image is user-facing output, not part of the rolling
      // activity burst, so it always gets its own row.
      return image ? (
        <div className="event-image">
          <ImageGallery images={[image]} compact />
        </div>
      ) : (
        <div className="event-line">
          <span className="hint">An image was published, but its reference is unreadable.</span>
        </div>
      );
    }
    case "user.message":
      return <UserMessage text={String(p.text ?? "")} attachments={p.attachments} />;
    case "tool.call":
      return (
        <div>
                    <div className="tool-line">
            <span style={{ color: p.ok ? "var(--green)" : "var(--red)" }}>{p.ok ? "✓" : "✕"}</span>
            <span>{p.name}</span>
            {p.output ? <span style={{ color: "var(--faint)" }}>{String(p.output).split("\n").length} lines</span> : null}
          </div>
        </div>
      );
    case "file.changed":
      return (
        <div className="event-line">
                    <span className="mono">{p.path}</span>
          <span style={{ color: "var(--green)" }}>+{p.additions}</span>
          <span style={{ color: "var(--red)" }}>−{p.deletions}</span>
        </div>
      );
    case "git.commit":
      return (
        <div>
                    <span className="commit-line">
            <I.IconCommit size={13} />
            <span style={{ color: "var(--faint)" }}>{p.sha.slice(0, 7)}</span>
            {p.subject}
          </span>
        </div>
      );
    case "test.result":
      return (
        <div>
                    <div className={`test-line ${p.status}`}>{p.name}</div>
        </div>
      );
    case "run.completed":
      return <RunCompletedEvent event={event} hasAnswer={hasAnswer} />;
    case "run.failed":
      return (
        <div>
                    <div className="msg" style={{ color: "var(--red)" }}>
            {p.error}
          </div>
        </div>
      );
    case "run.stalled":
      return (
        <div>
                    <div className="msg" style={{ color: "var(--amber)" }}>
            Stalled: {p.reason}
          </div>
        </div>
      );
    case "run.cancelled":
      return (
        <div className="event-line">
                    <span>Cancelled {p.reason ? `· ${p.reason}` : ""}</span>
        </div>
      );
    case "approval.requested":
      return (
        <div className="event-line">
                    <span style={{ color: "var(--amber)" }}>{p.title}</span>
        </div>
      );
    case "approval.resolved":
      return (
        <div className="event-line">
                    <span>Approval {p.decision}</span>
        </div>
      );
    case "attention.resolved":
      return (
        <div className="event-line">
                    <span style={{ color: "var(--faint)" }}>Attention resolved · {p.dedupeKey}</span>
        </div>
      );
    case "change.requested":
      return (
        <div className="event-line">
          <span style={{ color: "var(--faint)" }}>Pull request requested</span>{" "}
          <span>{String(p.title)}</span>
          {p.draft ? <span style={{ color: "var(--faint)" }}>· draft</span> : null}
        </div>
      );
    case "change.opened":
      return (
        <div className="event-line">
          <span>
            Opened{" "}
            <a href={String(p.url)} target="_blank" rel="noreferrer" className="pr-link">
              {String(p.provider) === "gitlab" ? "merge request" : "pull request"} #{String(p.number)}
            </a>{" "}
            <span style={{ color: "var(--faint)" }}>
              {String(p.head)} → {String(p.base)}
            </span>
          </span>
        </div>
      );
    case "change.ready":
      return (
        <div className="event-line">
          <span>
            Marked{" "}
            <a href={String(p.url)} target="_blank" rel="noreferrer" className="pr-link">
              {String(p.provider) === "gitlab" ? "merge request" : "pull request"} #{String(p.number)}
            </a>{" "}
            ready for review
          </span>
        </div>
      );
    case "change.failed":
      return (
        <div className="event-line">
          <span style={{ color: "var(--amber)" }}>
            {p.automatic ? "Could not open the pull request" : "Could not update the pull request"}: {String(p.error)}
          </span>
        </div>
      );
    case "workstream.integrated":
      return (
        <div className="event-line">
                    <span style={{ color: "var(--green)" }}>
            Merged into <span className="mono">{p.branch}</span>
          </span>
        </div>
      );
    case "workstream.archived":
      return (
        <div className="event-line">
          <span style={{ color: "var(--faint)" }}>Archived · hidden from the lists (branch kept)</span>
        </div>
      );
    case "workstream.unarchived":
      return (
        <div className="event-line">
          <span>Restored to the lists</span>
        </div>
      );
    default:
      return (
        <div className="event-line">
                    <span className="mono">{event.type}</span>
        </div>
      );
  }
}
