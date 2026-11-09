import type { AttentionItem, HarnessInstance, HarnessView, WorkstreamView } from "@autopilot/contracts";
import type { ReactNode } from "react";
import { postCommand } from "../lib/api";
import { workstreamReviewLabel } from "../lib/change";
import { needsSignIn } from "../lib/harness";
import { store, type GroupKey, type UiState } from "../lib/store";
import { UsageMeter } from "./HarnessUsage";
import * as I from "./icons";

interface Props {
  state: UiState;
  workstreams: WorkstreamView[];
}

const GROUP_LABEL: Record<GroupKey, string> = {
  needs_action: "Needs Action",
  running: "Running",
  in_progress: "In Progress",
  backlog: "Backlog",
  ready: "Review & Merge",
  queued: "Queued",
  recent: "Recent",
  archived: "Archived",
};

/**
 * A row is a div, not a button: rows contain action buttons, and nested
 * <button> elements are invalid HTML (the browser drops the inner handler).
 */
function Row({
  selected,
  attention,
  onClick,
  children,
}: {
  selected: boolean;
  attention?: string;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <div
      className="row"
      role="button"
      tabIndex={0}
      data-selected={selected}
      data-attention={attention}
      onClick={onClick}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          onClick();
        }
      }}
    >
      {children}
    </div>
  );
}

function kindIcon(kind: AttentionItem["kind"]) {
  switch (kind) {
    case "approval":
      return <I.IconShield size={15} />;
    case "failure":
      return <I.IconAlert size={15} />;
    case "clarification":
      return <I.IconChat size={15} />;
    default:
      return <I.IconBranch size={15} />;
  }
}

/**
 * Detection results are three-state: a harness can be present and healthy, or
 * present and broken (half-installed, wrong arch, failing version flag). The
 * broken case is the one worth surfacing, because it looks installed.
 *
 * A row is an *instance*, not a harness: two Claude configs are two rows, each
 * carrying its own plan and allowance.
 */
function HarnessInstanceRow({
  harness,
  instance,
  grouped,
}: {
  harness: HarnessView;
  instance: HarnessInstance;
  grouped: boolean;
}) {
  const tone = harness.status === "ready" ? "green" : harness.status === "broken" ? "amber" : "dim";
  const plan = instance.usage.plan ?? instance.usage.subscription;
  const title = grouped ? instance.name : harness.name;
  const detail = [instance.account, instance.usage.detail].filter(Boolean).join("\n");

  const meta = [
    !grouped && instance.name !== "Default" ? instance.name : null,
    instance.account,
    !instance.account && harness.version ? `v${harness.version}` : null,
    harness.status === "broken" ? "broken install" : null,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <div
      className={`harness-row${grouped ? " nested" : ""}`}
      role="button"
      tabIndex={0}
      onClick={() => store.set({ harnessOpen: harness.id })}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") store.set({ harnessOpen: harness.id });
      }}
      title={[
        instance.configPath ?? "ambient configuration",
        detail,
        harness.path,
        harness.others.length ? `also: ${harness.others.join(", ")}` : null,
        harness.detail,
      ]
        .filter(Boolean)
        .join("\n")}
    >
      <span className={`status-dot ${tone}`} style={{ marginTop: 0 }} />
      <span className="row-body">
        <span className="row-title harness-title">
          <span className="harness-label">{title}</span>
          {plan && <span className="plan-badge">{plan}</span>}
          {needsSignIn(instance.usage) && <span className="instance-tag warn">sign-in needed</span>}
        </span>
        {meta && <span className="row-sub">{meta}</span>}
        <UsageMeter usage={instance.usage} compact />
      </span>
    </div>
  );
}

export function Sidebar({ state, workstreams }: Props) {
  const projectName = (projectId: string) => state.projects.find((p) => p.id === projectId)?.name ?? "—";
  const shortModel = (model: string | null) => (model ? model.split("/")[0] : "—");

  const attentionRows: Array<{ ws: WorkstreamView; item: AttentionItem }> = [];
  for (const ws of workstreams) {
    for (const item of ws.attentions) attentionRows.push({ ws, item });
  }

  const running = workstreams.filter((w) => w.status === "running");
  const inProgress = workstreams.filter((w) => w.status === "in_progress");
  const backlog = workstreams.filter((w) => w.status === "backlog");
  const ready = workstreams.filter((w) => w.status === "ready_to_merge" || w.status === "ready_for_review");
  const queued = workstreams.filter((w) => w.status === "queued");
  const recent = workstreams.filter((w) => w.status === "done" || w.status === "cancelled" || w.status === "failed");
  const archived =
    state.projectId === "all" ? state.archived : state.archived.filter((w) => w.projectId === state.projectId);

  const online = state.runtimes.filter((r) => r.status === "online").length;

  // Only harnesses that exist on a machine are worth sidebar space. Rows are
  // filtered by the control plane to enabled instances (imported configs, or
  // the ambient config while nothing is imported).
  const present = state.harnesses.filter((h) => h.installed);
  const instanceCount = present.reduce((total, harness) => total + (harness.instances?.length ?? 0), 0);
  const signInCount = present.reduce(
    (total, harness) =>
      total + (harness.instances ?? []).filter((instance) => needsSignIn(instance.usage)).length,
    0,
  );

  const counts: Record<GroupKey, number> = {
    needs_action: attentionRows.length,
    running: running.length,
    in_progress: inProgress.length,
    backlog: backlog.length,
    ready: ready.length,
    queued: queued.length,
    recent: recent.length,
    archived: archived.length,
  };

  const select = (id: string) => store.set({ selectedId: id });

  const toggle = (key: GroupKey) => {
    // The archive is not part of the snapshot, so refresh the first time it is
    // opened rather than keeping it in memory for every client forever.
    if (key === "archived" && !state.groups.archived && !state.archivedLoaded) void store.refreshArchived();
    store.set({ groups: { ...state.groups, [key]: !state.groups[key] } });
  };

  const archive = async (id: string) => {
    await postCommand("workstream.archive", { workstreamId: id });
    void store.refreshArchived();
  };

  const restore = async (id: string) => {
    await postCommand("workstream.unarchive", { workstreamId: id });
    void store.refreshArchived();
  };

  const groupHead = (key: GroupKey) => (
    <button className="group-head" data-open={state.groups[key]} onClick={() => toggle(key)} aria-expanded={state.groups[key]}>
      <span className="chev">
        <I.IconChevron size={13} />
      </span>
      <span className="label">{GROUP_LABEL[key]}</span>
      {counts[key] > 0 && <span className={`count ${key === "needs_action" ? "attention" : ""}`}>{counts[key]}</span>}
    </button>
  );

  return (
    <aside className="sidebar" id="sidebar-pane">
      <div className="sidebar-head">
        <span className="sidebar-title">Workspace</span>
        <button className="icon-btn" title="Collapse sidebar (⌘B)" onClick={() => store.set({ sidebarCollapsed: true })}>
          <I.IconPanel size={15} />
        </button>
      </div>

      <div className="search">
        <I.IconSearch size={14} />
        <input
          placeholder="Find anything…"
          onFocus={() => store.set({ paletteOpen: true })}
          readOnly
          aria-label="Search"
        />
        <span className="kbd">⌘K</span>
      </div>

      <button
        className="btn primary sidebar-new-task"
        onClick={() => store.set({ composerOpen: true, composerTaskId: null })}
        title="New task (⌘N)"
      >
        <I.IconPlus size={13} />
        New task
      </button>

      <div className="sidebar-scroll">
        <section className="group">
          {groupHead("ready")}
          {state.groups.ready && (
            <div className="rows">
              {ready.length === 0 && <div className="empty-note">Nothing ready to review or merge.</div>}
              {ready.map((ws) => (
                <Row key={ws.id} selected={state.selectedId === ws.id} onClick={() => select(ws.id)}>
                  <span className="row-icon">
                    <I.IconBranch size={15} />
                  </span>
                  <span className="row-body">
                    <span className="row-title">{ws.title}</span>
                    <span className="row-sub">
                      {workstreamReviewLabel(ws) ??
                        (ws.status === "ready_for_review" ? "Ready for review" : "Ready to merge")}{" "}
                      · +{ws.stats.additions} −{ws.stats.deletions} · {ws.stats.commits} commit
                      {ws.stats.commits === 1 ? "" : "s"}
                    </span>
                  </span>
                  <span className="row-actions" onClick={(event) => event.stopPropagation()}>
                    <button className="btn tiny" title="Archive this branch" onClick={() => void archive(ws.id)}>
                      <I.IconArchive size={12} />
                    </button>
                  </span>
                </Row>
              ))}
            </div>
          )}
        </section>

        <section className="group">
          {groupHead("needs_action")}
          {state.groups.needs_action && (
            <div className="rows">
              {attentionRows.length === 0 && <div className="empty-note">Nothing needs you right now.</div>}
              {attentionRows.map(({ ws, item }) => (
                <Row
                  key={item.id}
                  selected={state.selectedId === ws.id}
                  attention={item.kind}
                  onClick={() => select(ws.id)}
                >
                  <span className={`row-icon ${item.severity === "urgent" ? "danger" : "warn"}`}>
                    {kindIcon(item.kind)}
                  </span>
                  <span className="row-body">
                    <span className="row-title">{item.kind === "approval" ? "Approve execution" : item.title}</span>
                    <span className="row-sub">{ws.title}</span>
                  </span>
                  <span className="row-actions" onClick={(event) => event.stopPropagation()}>
                    {item.kind === "approval" && item.approvalId ? (
                      <>
                        <button
                          className="btn tiny primary"
                          onClick={() => void postCommand("approval.resolve", { approvalId: item.approvalId, decision: "approved" })}
                        >
                          Approve
                        </button>
                        <button
                          className="btn tiny danger"
                          onClick={() => void postCommand("approval.resolve", { approvalId: item.approvalId, decision: "denied" })}
                        >
                          Deny
                        </button>
                      </>
                    ) : item.action === "retry" && ws.latestRun ? (
                      <button className="btn tiny" onClick={() => void postCommand("task.retry", { runId: ws.latestRun!.id })}>
                        Retry
                      </button>
                    ) : null}
                  </span>
                </Row>
              ))}
            </div>
          )}
        </section>

        <section className="group">
          {groupHead("running")}
          {state.groups.running && (
            <div className="rows">
              {running.length === 0 && <div className="empty-note">No agents running.</div>}
              {running.map((ws) => (
                <Row key={ws.id} selected={state.selectedId === ws.id} onClick={() => select(ws.id)}>
                  <span className="status-dot green" />
                  <span className="row-body">
                    <span className="row-title">{ws.title}</span>
                    <span className="row-sub">
                      {shortModel(ws.latestRun?.model ?? null)} · {projectName(ws.projectId)}
                    </span>
                  </span>
                </Row>
              ))}
            </div>
          )}
        </section>

        <section className="group">
          {groupHead("in_progress")}
          {state.groups.in_progress && (
            <div className="rows">
              {inProgress.length === 0 && <div className="empty-note">Nothing in progress.</div>}
              {inProgress.map((ws) => (
                <Row key={ws.id} selected={state.selectedId === ws.id} onClick={() => select(ws.id)}>
                  <span className="status-dot amber" />
                  <span className="row-body">
                    <span className="row-title">{ws.title}</span>
                    <span className="row-sub">
                      {ws.importedSession
                        ? `${ws.importedSession.adapter ?? ws.importedSession.harness} · ${ws.importedSession.model ?? "default model"}`
                        : `${shortModel(ws.latestRun?.model ?? null)} · ${projectName(ws.projectId)}`}
                    </span>
                  </span>
                </Row>
              ))}
            </div>
          )}
        </section>

        <section className="group">
          {groupHead("backlog")}
          {state.groups.backlog && (
            <div className="rows">
              {backlog.length === 0 && <div className="empty-note">No backlog.</div>}
              {backlog.map((ws) => (
                <Row key={ws.id} selected={state.selectedId === ws.id} onClick={() => select(ws.id)}>
                  <span className="row-icon">
                    <I.IconLayers size={15} />
                  </span>
                  <span className="row-body">
                    <span className="row-title">{ws.title}</span>
                    <span className="row-sub">
                      From Conductor · <span className="mono">{ws.branch}</span>
                    </span>
                  </span>
                </Row>
              ))}
            </div>
          )}
        </section>

        <section className="group">
          {groupHead("queued")}
          {state.groups.queued && (
            <div className="rows">
              {queued.length === 0 && <div className="empty-note">Queue is empty.</div>}
              {queued.map((ws) => (
                <Row key={ws.id} selected={state.selectedId === ws.id} onClick={() => select(ws.id)}>
                  <span className="row-icon">
                    <I.IconClock size={15} />
                  </span>
                  <span className="row-body">
                    <span className="row-title">{ws.title}</span>
                    <span className="row-sub">{projectName(ws.projectId)}</span>
                  </span>
                </Row>
              ))}
            </div>
          )}
        </section>

        <section className="group">
          {groupHead("recent")}
          {state.groups.recent && (
            <div className="rows">
              {recent.length === 0 && <div className="empty-note">Nothing completed yet.</div>}
              {recent.map((ws) => (
                <Row key={ws.id} selected={state.selectedId === ws.id} onClick={() => select(ws.id)}>
                  <span className={`status-dot ${ws.status === "done" ? "green" : "dim"}`} />
                  <span className="row-body">
                    <span className="row-title">{ws.title}</span>
                    <span className="row-sub">{ws.status === "done" ? "Merged" : ws.status}</span>
                  </span>
                  <span className="row-actions" onClick={(event) => event.stopPropagation()}>
                    <button className="btn tiny" title="Archive this branch" onClick={() => void archive(ws.id)}>
                      <I.IconArchive size={12} />
                    </button>
                  </span>
                </Row>
              ))}
            </div>
          )}
        </section>

        <section className="group">
          {groupHead("archived")}
          {state.groups.archived && (
            <div className="rows">
              {archived.length === 0 && <div className="empty-note">Nothing archived.</div>}
              {archived.map((ws) => (
                <Row key={ws.id} selected={state.selectedId === ws.id} onClick={() => select(ws.id)}>
                  <span className="row-icon">
                    <I.IconArchive size={15} />
                  </span>
                  <span className="row-body">
                    <span className="row-title">{ws.title}</span>
                    <span className="row-sub">{ws.branch}</span>
                  </span>
                  <span className="row-actions" onClick={(event) => event.stopPropagation()}>
                    <button className="btn tiny" title="Restore to the normal lists" onClick={() => void restore(ws.id)}>
                      Restore
                    </button>
                  </span>
                </Row>
              ))}
            </div>
          )}
        </section>

        {present.length > 0 && (
          <section className="group harnesses" data-open={state.harnessesOpen}>
            <button
              className="group-head"
              data-open={state.harnessesOpen}
              onClick={() => store.set({ harnessesOpen: !state.harnessesOpen })}
              aria-expanded={state.harnessesOpen}
            >
              <span className="chev">
                <I.IconChevron size={13} />
              </span>
              <span className="label">Harnesses</span>
              {signInCount > 0 && <span className="count attention">{signInCount}</span>}
              {instanceCount > 0 && <span className="count">{instanceCount}</span>}
            </button>
            {state.harnessesOpen && (
              <div className="rows">
                {present.map((h: HarnessView) => {
                  const instances = h.instances ?? [];
                  if (instances.length <= 1) {
                    const instance = instances[0];
                    return instance ? (
                      <HarnessInstanceRow key={instance.id} harness={h} instance={instance} grouped={false} />
                    ) : null;
                  }
                  return (
                    <div className="harness-group" key={h.id}>
                      <div className="harness-group-head">
                        <span className="harness-group-name">{h.name}</span>
                        <span className="count">{instances.length}</span>
                      </div>
                      {instances.map((instance) => (
                        <HarnessInstanceRow key={instance.id} harness={h} instance={instance} grouped />
                      ))}
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}
      </div>

      <div className="sidebar-foot">
        <I.IconLayers size={13} />
        <span className="grow">
          {online} runtime{online === 1 ? "" : "s"} connected
        </span>
        <span className={`status-dot ${online > 0 ? "green" : "dim"}`} style={{ marginTop: 0 }} />
      </div>
    </aside>
  );
}
