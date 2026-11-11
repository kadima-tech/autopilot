import {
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
  type ChangeRequestStatus,
  type StoredEvent,
  type WorkstreamView,
} from "@autopilot/contracts";
import { fetchChangeRequest, postCommand, relativeTime } from "../lib/api";
import {
  ACTIVITY_WINDOW_STEP,
  MAX_VISIBLE_ACTIVITY,
  hiddenActivityCount,
  tailWindow,
} from "../lib/activityWindow";
import { changeRequestNoun, mostRestrictiveChange, reviewStateDetail, reviewStateLabel } from "../lib/change";
import { mergeWorkstreamEvents } from "../lib/events";
import { ActivityGroupRow } from "../chat/entries/ActivityGroup";
import { TimelineRow } from "../chat/entries/TimelineRow";
import { condenseActivity, firstTaskPromptSeq } from "../chat/timeline";
import { catalogForAdapter, modelSupport } from "../lib/models";
import { readyHarnesses } from "../lib/store";
import { fetchWorkstreamEventPage, prependOlderEvents } from "../lib/workstreamEvents";
import { eventLog, store, type UiState } from "../lib/store";
import { workspaceAction } from "../lib/change";
import { AttachmentError, AttachmentStrip, AttachButton, useAttachments } from "./Attachments";
import { DiffView } from "./DiffView";
import { ModelPicker } from "./ModelPicker";
import { runsWithAgentAnswer } from "./RunCompleted";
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

export { TimelineRow, firstTaskPromptSeq };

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
  const canOpenChange = !hasChangeLink && reviewableStatus && hasReviewProvider;
  // A draft is not a merge blocker: the actionable next step is "Set ready".
  const mergeBlocker =
    hasChangeLink && reviewableStatus && liveChange && !isChangeRequestDraft(liveChange) && !liveChange.merged
      ? (changeRequestBlocker(liveChange, changeNoun) ??
        (changeRequestReadiness(liveChange) === "unknown" ? reviewDetail : null))
      : hasChangeLink && reviewableStatus && !liveChange
        ? (changeError ?? `Checking whether this ${changeNoun} can merge…`)
        : null;
  const draftNotice = isChangeRequestDraft(liveChange) ? reviewDetail : null;
  const statusLabel = reviewableStatus
    ? (reviewLabel ?? (hasChangeLink ? "Checking" : (STATUS_LABEL[workstream.status] ?? workstream.status)))
    : (STATUS_LABEL[workstream.status] ?? workstream.status);
  const reviewHint = hasChangeLink
    ? ""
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

        {actionError && (
          <div className="banner">
            <I.IconAlert size={15} />
            <span style={{ flex: 1 }}>{actionError}</span>
          </div>
        )}

        {!actionError && actionNote && (
          <div className="banner neutral">
            <I.IconCheck size={15} />
            <span style={{ flex: 1 }}>{actionNote}</span>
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
