import { useEffect, useState } from "react";
import {
  PROJECT_STAGE_LABELS,
  emptyHarnessModelCatalog,
  normalizeHarnessModel,
  projectHarnessPolicy,
  type HarnessInstance,
  type HarnessView,
  type ProjectTaskSummary,
  type ProjectTaskView,
  type ProjectView,
  type WorkstreamStatus,
  type WorkstreamView,
} from "@autopilot/contracts";
import { postCommand, relativeTime } from "../lib/api";
import { modelSupport } from "../lib/models";
import { readyHarnesses, store, type UiState } from "../lib/store";
import { DesignSurface } from "./DesignSurface";
import { GithubIntegrationPanel } from "./GithubIntegrationPanel";
import { LinearIntegrationPanel } from "./LinearIntegrationPanel";
import { McpAccessPanel } from "./McpAccessPanel";
import { ToolsPanel } from "./ToolsPanel";
import { ModelPicker } from "./ModelPicker";
import { ProjectStageBadge } from "./ProjectStageBadge";
import { usageSummary } from "./HarnessUsage";
import * as I from "./icons";

export type ProjectDetailTab =
  | "overview"
  | "design"
  | "repositories"
  | "harnesses"
  | "integrations"
  | "agents"
  | "rules"
  | "skills";

const TABS: Array<{ id: ProjectDetailTab; label: string; icon: (props: { size?: number }) => React.ReactNode }> = [
  { id: "overview", label: "Overview", icon: (props) => <I.IconLayers {...props} /> },
  { id: "design", label: "Design", icon: (props) => <I.IconSparkles {...props} /> },
  { id: "repositories", label: "Repositories", icon: (props) => <I.IconBranch {...props} /> },
  { id: "harnesses", label: "Harnesses", icon: (props) => <I.IconSettings {...props} /> },
  { id: "integrations", label: "Integrations", icon: (props) => <I.IconShield {...props} /> },
  { id: "agents", label: "Agents", icon: (props) => <I.IconTerminal {...props} /> },
  { id: "rules", label: "Rules", icon: (props) => <I.IconShield {...props} /> },
  { id: "skills", label: "Skills", icon: (props) => <I.IconSparkles {...props} /> },
];

function statusLabel(status: WorkstreamStatus): string {
  return status.replace(/_/g, " ");
}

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

/** Stable comparison of the account assignments for the harnesses in view. */
function accountKey(accounts: Record<string, string>, adapters: string[]): string {
  const visible = new Set(adapters);
  return Object.entries(accounts)
    .filter(([adapter]) => visible.has(adapter))
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([adapter, profileId]) => `${adapter}=${profileId}`)
    .join("\u0000");
}

/** Stable comparison of the model choices for the harnesses in view. */
function modelKey(models: Record<string, string>, adapters: string[]): string {
  const visible = new Set(adapters);
  return Object.entries(models)
    .filter(([adapter]) => visible.has(adapter))
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([adapter, model]) => `${adapter}=${model}`)
    .join("\u0000");
}

type ReadyHarness = HarnessView & { adapter: string };

/**
 * The ambient identity is always a valid project assignment, but a runtime
 * hides it once accounts are imported. Add a row for it so the instance list
 * can still express "use whichever account is signed in" without a dropdown.
 */
function ambientInstance(harness: ReadyHarness): HarnessInstance {
  return {
    id: `${harness.id}:ambient`,
    harnessId: harness.id,
    runtimeId: harness.runtimeId,
    name: "Ambient config",
    account: null,
    configPath: null,
    profileId: null,
    usage: {
      status: "unavailable",
      allowance: "unknown",
      subscription: null,
      plan: null,
      windows: [],
      stale: false,
      detail: "Uses whichever account is signed in on the machine.",
      fetchedAt: null,
    },
  };
}

function Metric({ label, value, hint }: { label: string; value: number | string; hint?: string }) {
  return (
    <div className="project-detail-metric">
      <span className="project-detail-metric-value">{value}</span>
      <span className="project-detail-metric-label">{label}</span>
      {hint ? <span className="project-detail-metric-hint">{hint}</span> : null}
    </div>
  );
}

function TaskRow({ task }: { task: ProjectTaskSummary }) {
  return (
    <button
      className="project-detail-row"
      onClick={() => store.openProjectTask(task.id)}
    >
      <span className={`status-dot ${task.progress.needsAction > 0 ? "red" : task.status === "done" ? "green" : "dim"}`} />
      <span className="project-detail-row-title">{task.title}</span>
      <span className="project-detail-row-meta">{task.status.replace(/_/g, " ")}</span>
      <I.IconChevronRight size={11} />
    </button>
  );
}

function WorkstreamRow({ workstream }: { workstream: WorkstreamView }) {
  return (
    <button
      className="project-detail-row"
      onClick={() => {
        store.focusProject(workstream.projectId);
        store.set({ selectedId: workstream.id });
      }}
    >
      <span className={`status-dot ${statusTone(workstream.status)}`} />
      <span className="project-detail-row-title">{workstream.title}</span>
      <span className="project-detail-row-meta">{statusLabel(workstream.status)}</span>
      <span className="project-detail-row-meta">{relativeTime(workstream.updatedAt)}</span>
      <I.IconChevronRight size={11} />
    </button>
  );
}

export function ProjectDetail({
  state,
  project,
  initialTab = "overview",
}: {
  state: UiState;
  project: ProjectView;
  initialTab?: ProjectDetailTab;
}) {
  const [tab, setTab] = useState<ProjectDetailTab>(initialTab);
  useEffect(() => {
    setTab(initialTab);
  }, [initialTab]);
  const [harnessDraft, setHarnessDraft] = useState<{
    projectId: string;
    allowed: string[];
    defaultHarness: string;
    accounts: Record<string, string>;
    models: Record<string, string>;
  } | null>(null);
  const [harnessBusy, setHarnessBusy] = useState(false);
  const [harnessError, setHarnessError] = useState<string | null>(null);
  const [harnessNote, setHarnessNote] = useState<string | null>(null);
  const repositories = project.repositories ?? [];
  const tasks = state.projectTasks
    .filter((task) => task.projectId === project.id)
    .sort((a, b) => a.sortOrder - b.sortOrder || a.createdAt.localeCompare(b.createdAt));
  const workstreams = state.workstreams
    .filter((workstream) => workstream.projectId === project.id)
    .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  const harnesses = readyHarnesses(state);
  const harnessPolicy = projectHarnessPolicy(project.configuration);
  const harnessAdapters = harnesses.map((harness) => harness.adapter);
  const initialAllowed =
    harnessPolicy.allowedHarnesses === null
      ? [
          ...harnessAdapters,
          ...(harnessPolicy.defaultHarness ? [harnessPolicy.defaultHarness] : []),
        ]
      : harnessPolicy.allowedHarnesses;
  const activeHarnessDraft =
    harnessDraft && harnessDraft.projectId === project.id
      ? harnessDraft
      : {
          projectId: project.id,
          allowed: Array.from(new Set(initialAllowed)),
          defaultHarness: harnessPolicy.defaultHarness ?? "",
          accounts: { ...harnessPolicy.harnessAccounts },
          models: { ...harnessPolicy.harnessModels },
        };
  const allowedHarnessSet = new Set(activeHarnessDraft.allowed);
  const configuredHarness =
    activeHarnessDraft.defaultHarness && allowedHarnessSet.has(activeHarnessDraft.defaultHarness)
      ? activeHarnessDraft.defaultHarness
      : null;
  // The project assigns one identity per harness, so the panel lists instances
  // (accounts) rather than a harness row with an account dropdown. Every
  // harness keeps an ambient row even when imported accounts hide it.
  const harnessInstanceOptions = harnesses.flatMap((harness) => {
    const instances = harness.instances ?? [];
    const hasAmbient = instances.some((instance) => instance.profileId === null);
    return [...(hasAmbient ? [] : [ambientInstance(harness)]), ...instances].map((instance) => ({
      harness,
      instance,
    }));
  });
  const instanceSelected = (harness: ReadyHarness, instance: HarnessInstance): boolean =>
    allowedHarnessSet.has(harness.adapter) &&
    (activeHarnessDraft.accounts[harness.adapter] ?? "") === (instance.profileId ?? "");
  const selectedInstanceCount = harnessInstanceOptions.filter(({ harness, instance }) =>
    instanceSelected(harness, instance),
  ).length;
  const staleAccountHarnesses = Object.entries(activeHarnessDraft.accounts)
    .filter(([adapter, profileId]) => {
      const harness = harnesses.find((row) => row.adapter === adapter);
      if (!harness) return false;
      return !(harness.instances ?? []).some((instance) => instance.profileId === profileId);
    })
    .map(([adapter]) => harnesses.find((row) => row.adapter === adapter)?.name ?? adapter);
  const initialSorted = Array.from(new Set(initialAllowed)).sort();
  const draftSorted = Array.from(allowedHarnessSet).sort();
  const harnessPolicyDirty =
    initialSorted.join("\u0000") !== draftSorted.join("\u0000") ||
    (activeHarnessDraft.defaultHarness || "") !== (harnessPolicy.defaultHarness ?? "") ||
    accountKey(activeHarnessDraft.accounts, initialSorted) !== accountKey(harnessPolicy.harnessAccounts, initialSorted) ||
    modelKey(activeHarnessDraft.models, initialSorted) !== modelKey(harnessPolicy.harnessModels, initialSorted);
  // A removed model is never replaced silently: it stays in the draft, is
  // marked unsupported with the live alternatives, and saving is blocked until
  // the user reconciles it.
  const unsupportedModels = harnesses
    .filter((harness) => allowedHarnessSet.has(harness.adapter))
    .map((harness) => ({
      harness,
      support: modelSupport(
        harness.adapter,
        activeHarnessDraft.models[harness.adapter],
        harness.models ??
          emptyHarnessModelCatalog(`${harness.name} has not reported a live model list yet.`),
      ),
    }))
    .filter((entry) => entry.support.state === "unsupported");

  const updateHarnessDraft = (patch: {
    allowed?: string[];
    defaultHarness?: string;
    accounts?: Record<string, string>;
    models?: Record<string, string>;
  }) => {
    setHarnessDraft({ ...activeHarnessDraft, ...patch });
  };

  const toggleHarnessInstance = (harness: ReadyHarness, instance: HarnessInstance, checked: boolean) => {
    const adapter = harness.adapter;
    const profileId = instance.profileId ?? "";
    if (!checked) {
      // Only the selected instance can be unchecked. Clicking a different card
      // for the same harness must not disable the harness by accident.
      if (!instanceSelected(harness, instance)) return;
      const allowed = activeHarnessDraft.allowed.filter((entry) => entry !== adapter);
      const accounts = { ...activeHarnessDraft.accounts };
      delete accounts[adapter];
      updateHarnessDraft({
        allowed,
        accounts,
        defaultHarness:
          activeHarnessDraft.defaultHarness === adapter ? "" : activeHarnessDraft.defaultHarness,
      });
      return;
    }
    const allowed = Array.from(new Set([...activeHarnessDraft.allowed, adapter]));
    const accounts = { ...activeHarnessDraft.accounts };
    if (profileId) accounts[adapter] = profileId;
    else delete accounts[adapter];
    updateHarnessDraft({ allowed, accounts });
  };

  const saveHarnessPolicy = async () => {
    // Harnesses assigned earlier but offline right now are kept: the panel can
    // only toggle what the runtime reports, and a temporary outage must not
    // silently drop the project's policy.
    const configuredOnly = (harnessPolicy.allowedHarnesses ?? []).filter(
      (adapter) => !harnessAdapters.includes(adapter),
    );
    const allowed = Array.from(
      new Set([...harnessAdapters.filter((adapter) => allowedHarnessSet.has(adapter)), ...configuredOnly]),
    );
    const defaultHarness =
      activeHarnessDraft.defaultHarness && allowed.includes(activeHarnessDraft.defaultHarness)
        ? activeHarnessDraft.defaultHarness
        : null;
    // Keep an account only while its harness is allowed and the profile still
    // exists. An offline harness is the exception: its profiles cannot be
    // checked from here, so a temporary outage must not erase the assignment.
    const accounts: Record<string, string> = {};
    for (const [adapter, profileId] of Object.entries(activeHarnessDraft.accounts)) {
      if (!allowed.includes(adapter)) continue;
      const detected = harnesses.find((harness) => harness.adapter === adapter);
      if (detected && !detected.profiles.some((profile) => profile.id === profileId)) continue;
      accounts[adapter] = profileId;
    }
    // Save the model alongside the harness it belongs to. An unsupported
    // choice is kept in the draft and never replaced here; the button only
    // becomes available once every saved choice is supported.
    const models: Record<string, string> = {};
    for (const [adapter, model] of Object.entries(activeHarnessDraft.models)) {
      if (!allowed.includes(adapter)) continue;
      const normalized = normalizeHarnessModel(model, adapter);
      if (normalized) models[adapter] = normalized;
    }
    const configuration: Record<string, unknown> = {
      ...(project.configuration ?? {}),
      allowedHarnesses: allowed,
      defaultHarness,
      harnessAccounts: accounts,
      harnessModels: models,
    };
    // Canonical keys only; the aliases above are accepted on read for older
    // configs so a save migrates them.
    delete configuration.harnesses;
    delete configuration.allowedAdapters;
    delete configuration.defaultAdapter;
    delete configuration.accounts;
    delete configuration.models;

    setHarnessBusy(true);
    setHarnessError(null);
    setHarnessNote(null);
    const res = await postCommand("project.update", { projectId: project.id, configuration });
    setHarnessBusy(false);
    if (!res.ok) {
      setHarnessError(res.error ?? "Could not save the harness assignment.");
      return;
    }
    setHarnessDraft({ projectId: project.id, allowed, defaultHarness: defaultHarness ?? "", accounts, models });
    setHarnessNote("Harness, account and model assignment saved.");
    await store.refreshSnapshot();
  };

  const activity = project.lastActiveAt ?? project.updatedAt ?? project.createdAt ?? null;
  const defaultBranches = Array.from(new Set(repositories.map((repo) => repo.defaultBranch)));

  const openBoard = () => {
    store.set({
      view: "board",
      boardFilters: { ...state.boardFilters, projectIds: [project.id], query: "" },
    });
    if (!state.projectTasksLoaded) void store.refreshProjectTasks();
  };

  return (
    <div className="project-detail">
      <button className="btn tiny project-detail-back" onClick={() => store.closeProject()}>
        <I.IconChevron size={11} style={{ transform: "rotate(90deg)" }} />
        All projects
      </button>

      <div className="project-detail-hero">
        <div className="project-detail-heading">
          <div className="project-detail-eyebrow">
            <ProjectStageBadge stage={project.stage} />
            <span>{project.organization ?? "Local"}</span>
            {project.source === "conductor" ? <span className="tag">imported</span> : null}
          </div>
          <h1 className="project-detail-title">{project.name}</h1>
          <p className="project-detail-description">
            {project.description?.trim() || "No description yet. Project settings is the place to capture what this container is for."}
          </p>
          <div className="project-detail-actions">
            <button
              className="btn"
              onClick={() => store.set({ projectDialogOpen: true, projectManageId: project.id })}
            >
              <I.IconSettings size={12} />
              Project settings
            </button>
            <button className="btn" onClick={openBoard}>
              <I.IconLayers size={12} />
              Open planning
            </button>
            <button className="btn" onClick={() => store.focusProject(project.id)}>
              <I.IconBranch size={12} />
              Open engineering
            </button>
            <button
              className="btn primary"
              onClick={() => store.set({ composerOpen: true, composerTaskId: null, projectId: project.id })}
            >
              <I.IconPlus size={12} />
              New task
            </button>
          </div>
        </div>

        <div className="project-detail-metrics">
          <Metric label="repositories" value={repositories.length} />
          <Metric label="planning tasks" value={project.taskCount ?? tasks.length} />
          <Metric label="active workstreams" value={project.activeWorkstreams} />
          <Metric label="last activity" value={activity ? relativeTime(activity) : "—"} />
        </div>
      </div>

      <div className="project-detail-tabs" role="tablist" aria-label="Project sections">
        {TABS.map((entry) => {
          const Icon = entry.icon;
          const count =
            entry.id === "repositories"
              ? repositories.length
              : entry.id === "harnesses"
                ? selectedInstanceCount
                : entry.id === "integrations"
                  ? state.providers.length + (project.integrations?.length ?? 0)
                  : null;
          return (
            <button
              key={entry.id}
              role="tab"
              aria-selected={tab === entry.id}
              data-active={tab === entry.id}
              className="project-detail-tab"
              onClick={() => setTab(entry.id)}
            >
              <Icon size={12} />
              {entry.label}
              {count !== null ? <span className="count">{count}</span> : null}
            </button>
          );
        })}
      </div>

      <div className="project-detail-body" role="tabpanel">
        {tab === "overview" ? (
          <div className="project-detail-columns">
            <section className="project-detail-panel">
              <div className="project-detail-panel-head">
                <span>About</span>
              </div>
              <div className="project-detail-about">
                <p>{project.description?.trim() || "This project has no description yet."}</p>
                <dl>
                  <div>
                    <dt>Stage</dt>
                    <dd>{PROJECT_STAGE_LABELS[project.stage]}</dd>
                  </div>
                  <div>
                    <dt>Source</dt>
                    <dd>{project.source === "conductor" ? "Imported from Conductor" : "Created in Autopilot"}</dd>
                  </div>
                  <div>
                    <dt>Workspaces</dt>
                    <dd>
                      {project.openWorkspaces} open · {project.totalWorkspaces} total
                    </dd>
                  </div>
                  <div>
                    <dt>Configuration keys</dt>
                    <dd>{Object.keys(project.configuration ?? {}).length || "None yet"}</dd>
                  </div>
                </dl>
              </div>
            </section>

            <section className="project-detail-panel">
              <div className="project-detail-panel-head">
                <span>Planning tasks</span>
                <span className="count">{tasks.length}</span>
                <span className="grow" />
                <button className="btn tiny" onClick={openBoard}>
                  Open board
                </button>
              </div>
              {!state.projectTasksLoaded ? (
                <div className="empty-note">Loading planning tasks…</div>
              ) : tasks.length === 0 ? (
                <div className="project-detail-empty">No planning tasks yet. Capture intent on the planning board.</div>
              ) : (
                <div className="project-detail-rows">
                  {tasks.slice(0, 6).map((task) => (
                    <TaskRow key={task.id} task={task} />
                  ))}
                </div>
              )}
            </section>

            <section className="project-detail-panel project-detail-panel-wide">
              <div className="project-detail-panel-head">
                <span>Recent workstreams</span>
                <span className="count">{workstreams.length}</span>
                <span className="grow" />
                <button className="btn tiny" onClick={() => store.focusProject(project.id)}>
                  Open engineering
                </button>
              </div>
              {workstreams.length === 0 ? (
                <div className="project-detail-empty">
                  No workstreams yet. Start one with New task, or spawn from a planning task.
                </div>
              ) : (
                <div className="project-detail-rows">
                  {workstreams.slice(0, 8).map((workstream) => (
                    <WorkstreamRow key={workstream.id} workstream={workstream} />
                  ))}
                </div>
              )}
            </section>
          </div>
        ) : null}

        {tab === "design" ? (
          <DesignSurface state={state} project={project} />
        ) : null}

        {tab === "repositories" ? (
          <div className="project-detail-columns">
            <section className="project-detail-panel project-detail-panel-wide">
              <div className="project-detail-panel-head">
                <span>Repositories</span>
                <span className="count">{repositories.length}</span>
                <span className="grow" />
                <button
                  className="btn tiny"
                  onClick={() => store.set({ projectDialogOpen: true, projectManageId: project.id })}
                >
                  <I.IconPlus size={11} />
                  Manage repositories
                </button>
              </div>
              {repositories.length === 0 ? (
                <div className="project-detail-empty">
                  This project has no checkout yet. Add one or assign a repository from another project in
                  project settings.
                </div>
              ) : (
                <div className="project-detail-repos">
                  {repositories.map((repo) => (
                    <div className="project-detail-repo" key={repo.id}>
                      <span className="row-icon">
                        <I.IconBranch size={14} />
                      </span>
                      <span className="project-detail-repo-body">
                        <span className="project-detail-repo-name">{repo.name}</span>
                        <span className="project-detail-repo-sub">
                          {repo.remoteUrl ?? "Local only — no remote"} · base{" "}
                          <span className="mono">{repo.defaultBranch}</span>
                        </span>
                        <span className="project-detail-repo-meta">
                          {repo.provider} · {repo.workstreamCount} workstream
                          {repo.workstreamCount === 1 ? "" : "s"}
                          {repo.activeWorkstreams > 0 ? ` · ${repo.activeWorkstreams} active` : ""}
                        </span>
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </section>
            <section className="project-detail-panel project-detail-note">
              <div className="project-detail-panel-head">
                <span>Ownership</span>
              </div>
              <p>
                A repository belongs to exactly one project. Assigning an existing checkout moves its
                workstreams with it, which is how a plan that started as several imported projects becomes
                one container.
              </p>
            </section>
          </div>
        ) : null}

        {tab === "harnesses" ? (
          <div className="project-detail-columns">
            <section className="project-detail-panel project-detail-panel-wide">
              <div className="project-detail-panel-head">
                <span>Harness instances available to this project</span>
                <span className="count">{selectedInstanceCount}</span>
                <span className="grow" />
                {harnesses.length > 0 ? (
                  <>
                    <button
                      className="btn tiny"
                      disabled={harnessBusy}
                      onClick={() => updateHarnessDraft({ allowed: harnessAdapters })}
                    >
                      Enable all harnesses
                    </button>
                    <button
                      className="btn tiny"
                      disabled={harnessBusy}
                      onClick={() => updateHarnessDraft({ allowed: [], defaultHarness: "", accounts: {} })}
                    >
                      Clear
                    </button>
                  </>
                ) : null}
              </div>
              {harnesses.length === 0 ? (
                <div className="project-detail-empty">
                  No harness is detected and ready on this machine. Install or sign in to one from the
                  harness panel; project-level assignment will appear here.
                </div>
              ) : (
                <div className="project-facet-grid">
                  {harnessInstanceOptions.map(({ harness, instance }) => {
                    const selected = instanceSelected(harness, instance);
                    const profileId = instance.profileId ?? "";
                    const isDefault = selected && configuredHarness === harness.adapter;
                    const summary = usageSummary(instance.usage);
                    return (
                      <div
                        className="project-facet-card project-harness-card"
                        key={`${harness.id}:${instance.id}`}
                        data-configured={isDefault}
                        data-allowed={selected}
                        data-account={profileId}
                        data-instance={instance.id}
                      >
                        <span className="project-facet-title">
                          <label className="project-harness-toggle">
                            <input
                              type="checkbox"
                              checked={selected}
                              aria-label={`Assign ${harness.name} ${
                                profileId ? instance.name : "ambient config"
                              } to this project`}
                              onChange={(event) =>
                                toggleHarnessInstance(harness, instance, event.target.checked)
                              }
                            />
                            <span>{profileId ? instance.name : "Ambient config"}</span>
                          </label>
                          {isDefault ? <span className="tag">default</span> : null}
                        </span>
                        <span className="project-facet-sub">
                          {harness.name}
                          {harness.version ? ` v${harness.version}` : ""}
                          {instance.runtimeId ? ` · ${instance.runtimeId}` : ""}
                        </span>
                        <span className="project-facet-meta">
                          {instance.account ?? instance.configPath ?? "Uses the ambient sign-in"}
                        </span>
                        <span className="project-facet-meta">
                          {summary || (profileId ? "usage not reported" : "ambient configuration")}
                        </span>
                      </div>
                    );
                  })}
                </div>
              )}
              {staleAccountHarnesses.length > 0 ? (
                <div className="banner neutral">
                  An assigned account is no longer detected for {staleAccountHarnesses.join(", ")}. Choose
                  an instance or save to clear the assignment.
                </div>
              ) : null}

              <div className="project-harness-policy">
                <div className="field">
                  <label htmlFor="project-default-harness">Project default harness</label>
                  <select
                    id="project-default-harness"
                    value={configuredHarness ?? ""}
                    disabled={harnessBusy || harnesses.length === 0}
                    onChange={(event) => updateHarnessDraft({ defaultHarness: event.target.value })}
                  >
                    <option value="">Auto — first allowed harness</option>
                    {harnesses
                      .filter((harness) => allowedHarnessSet.has(harness.adapter))
                      .map((harness) => (
                        <option key={harness.id} value={harness.adapter}>
                          {harness.name}
                        </option>
                      ))}
                  </select>
                  <span className="hint">
                    New tasks start here when the project is auto-routed; the selected instance for that
                    harness supplies its account. A worker can still pick another for one task.
                  </span>
                </div>

                {harnesses.some((harness) => allowedHarnessSet.has(harness.adapter)) ? (
                  <div className="project-harness-models">
                    <div className="project-detail-panel-head">
                      <span>Model for each assigned harness</span>
                    </div>
                    <p className="hint">
                      The live set comes from the harness itself. “Harness default” is an explicit choice;
                      a model left not set is not a saved choice, and routing resolves the harness default
                      when work starts.
                    </p>
                    {harnesses
                      .filter((harness) => allowedHarnessSet.has(harness.adapter))
                      .map((harness) => (
                        <ModelPicker
                          key={harness.id}
                          adapter={harness.adapter}
                          catalog={
                            harness.models ??
                            emptyHarnessModelCatalog(
                              `${harness.name} has not reported a live model list yet.`,
                            )
                          }
                          value={activeHarnessDraft.models[harness.adapter] ?? ""}
                          label={`${harness.name} model`}
                          allowNotSet
                          notSetLabel="Not set — auto-routing uses the harness default"
                          disabled={harnessBusy}
                          onChange={(next) => {
                            const models = { ...activeHarnessDraft.models };
                            const normalized = normalizeHarnessModel(next, harness.adapter);
                            if (normalized) models[harness.adapter] = normalized;
                            else delete models[harness.adapter];
                            updateHarnessDraft({ models });
                          }}
                          onRefresh={() => store.refreshHarnessModels(harness.adapter)}
                        />
                      ))}
                  </div>
                ) : null}

                {harnessNote ? <div className="banner neutral">{harnessNote}</div> : null}
                {harnessError ? <div className="banner">{harnessError}</div> : null}
                {unsupportedModels.length > 0 ? (
                  <div className="banner" role="alert">
                    A saved model is no longer reported by{" "}
                    {unsupportedModels.map((entry) => entry.harness.name).join(", ")}. Choose a supported
                    model above before saving; no model is substituted automatically.
                  </div>
                ) : null}

                <div className="project-harness-actions">
                  <span className="hint">
                    {selectedInstanceCount} of {harnessInstanceOptions.length} detected instance
                    {harnessInstanceOptions.length === 1 ? "" : "s"} assigned to this project.
                  </span>
                  <span className="grow" />
                  <button
                    className="btn primary"
                    disabled={harnessBusy || !harnessPolicyDirty || unsupportedModels.length > 0}
                    onClick={() => void saveHarnessPolicy()}
                  >
                    {harnessBusy ? "Saving…" : "Save harness assignment"}
                  </button>
                </div>
              </div>
            </section>
            <section className="project-detail-panel project-detail-note">
              <div className="project-detail-panel-head">
                <span>Project harness policy</span>
              </div>
              <p>
                Only assigned harnesses are offered in the new-task composer for this project, and{" "}
                <span className="mono">task.create</span> rejects any other harness. Each harness is listed
                by its instances (accounts); selecting one assigns that harness and pins the account, and
                selecting another instance for the same harness replaces it. Auto-routing starts with the
                project default, then falls back to another assigned harness detected on an online runtime.
                A worker can still pick a different account for one task.
              </p>
            </section>
          </div>
        ) : null}

        {tab === "integrations" ? (
          <div className="project-detail-columns">
            <section className="project-detail-panel project-detail-panel-wide">
              <LinearIntegrationPanel project={project} />
            </section>
            <section className="project-detail-panel project-detail-panel-wide">
              <GithubIntegrationPanel project={project} />
            </section>
            <section className="project-detail-panel project-detail-panel-wide">
              <div className="project-detail-panel-head">
                <span>Forge integrations</span>
                <span className="count">{state.providers.length}</span>
              </div>
              {state.providers.length === 0 ? (
                <div className="project-detail-empty">No provider status has been read yet.</div>
              ) : (
                <div className="project-facet-grid">
                  {state.providers.map((provider) => (
                    <div className="project-facet-card" key={provider.id} data-configured={provider.available}>
                      <div className="project-facet-title">
                        {provider.label}
                        <span className={`tag ${provider.available ? "" : "muted"}`}>
                          {provider.available ? "connected" : "unavailable"}
                        </span>
                      </div>
                      <div className="project-facet-sub">{provider.detail}</div>
                      <div className="project-facet-meta">
                        {provider.capabilities.push ? "push" : "no push"} ·{" "}
                        {provider.capabilities.changeRequests ? "change requests" : "no change requests"}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>
            <section className="project-detail-panel project-detail-note">
              <div className="project-detail-panel-head">
                <span>Repository links</span>
              </div>
              {repositories.length === 0 ? (
                <p>Add a repository before linking a forge integration.</p>
              ) : (
                <div className="project-detail-link-list">
                  {repositories.map((repo) => (
                    <div key={repo.id}>
                      <span>{repo.name}</span>
                      <span className={repo.hasRemote ? "green" : "faint"}>
                        {repo.hasRemote ? repo.provider : "local"}
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </section>
          </div>
        ) : null}

        {tab === "agents" ? (
          <>
            <ToolsPanel project={project} />
            <McpAccessPanel project={project} />
          </>
        ) : null}

        {tab === "rules" ? (
          <div className="project-detail-columns">
            <section className="project-detail-panel project-detail-panel-wide">
              <div className="project-detail-panel-head">
                <span>Project guardrails</span>
              </div>
              <div className="project-rule-list">
                <div>
                  <I.IconShield size={13} />
                  <span>
                    <strong>Risk gate</strong>
                    <span className="hint">Medium risk and above needs approval before a run starts.</span>
                  </span>
                </div>
                <div>
                  <I.IconSparkles size={13} />
                  <span>
                    <strong>Pull request contract</strong>
                    <span className="hint">
                      Runs commit only in their own worktree and hand the PR title/description to the platform.
                    </span>
                  </span>
                </div>
                <div>
                  <I.IconBranch size={13} />
                  <span>
                    <strong>Default bases</strong>
                    <span className="hint">
                      {defaultBranches.length > 0 ? defaultBranches.join(", ") : "No repository yet"} — used
                      for the first branch unless a task overrides it.
                    </span>
                  </span>
                </div>
              </div>
            </section>
            <section className="project-detail-panel project-detail-note">
              <div className="project-detail-panel-head">
                <span>Project-specific rules</span>
              </div>
              <p>
                Per-project instructions, protected paths and conventions will sit here. The platform-wide
                gates above already apply to every run.
              </p>
            </section>
          </div>
        ) : null}

        {tab === "skills" ? (
          <div className="project-detail-columns">
            <section className="project-detail-panel project-detail-panel-wide">
              <div className="project-detail-panel-head">
                <span>Project skills</span>
                <span className="count">0</span>
              </div>
              <div className="project-detail-empty">
                No project-specific skills yet. This is where reusable instructions for this product will be
                attached, so a run can discover them without repeating context in every objective.
              </div>
            </section>
            <section className="project-detail-panel project-detail-note">
              <div className="project-detail-panel-head">
                <span>How skills will work</span>
              </div>
              <p>
                Skills stay attached to the project container, alongside its repositories and rules. A run
                inherits them from the project it belongs to, not from a global install.
              </p>
            </section>
          </div>
        ) : null}
      </div>
    </div>
  );
}
