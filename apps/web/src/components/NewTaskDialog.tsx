import { useState } from "react";
import {
  emptyHarnessModelCatalog,
  projectHarnessAccount,
  projectHarnessModel,
  projectHarnessPolicy,
  type ProjectHarnessPolicy,
  type ProjectTaskSummary,
  type ProjectTaskView,
  type ProjectView,
  type Risk,
} from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import { modelSupport } from "../lib/models";
import { readyHarnesses, store, type UiState } from "../lib/store";
import { AttachmentError, AttachmentStrip, AttachButton, useAttachments } from "./Attachments";
import { usageSummary } from "./HarnessUsage";
import { ModelPicker } from "./ModelPicker";

const AUTO = "auto";

/**
 * Harness choices come from detection, not a hard-coded list: a machine without
 * OpenCode must not be offered OpenCode. A project can also assign a subset, so
 * a harness the project does not allow is not offered even when detected. The
 * server still fails closed if the fleet changes between opening this dialog
 * and submitting.
 */
function harnessOptions(
  state: UiState,
  policy: ProjectHarnessPolicy,
): Array<{ value: string; label: string }> {
  const options = [{ value: AUTO, label: "Auto — route to a detected harness" }];
  for (const harness of readyHarnesses(state)) {
    if (policy.allowedHarnesses !== null && !policy.allowedHarnesses.includes(harness.adapter)) continue;
    const version = harness.version ? ` v${harness.version}` : "";
    options.push({ value: harness.adapter, label: `${harness.name}${version}` });
  }
  // The deterministic adapter is not an external harness; keep it available
  // for diagnostics even when the project has assigned a restricted fleet.
  options.push({ value: "scripted", label: "Scripted (deterministic, no LLM)" });
  return options;
}

function preferredHarness(options: Array<{ value: string }>, policy: ProjectHarnessPolicy): string {
  if (policy.defaultHarness && options.some((option) => option.value === policy.defaultHarness)) {
    return policy.defaultHarness;
  }
  return AUTO;
}

function allowedHarnessNames(state: UiState, policy: ProjectHarnessPolicy): string[] {
  if (policy.allowedHarnesses === null) return [];
  return policy.allowedHarnesses.map(
    (adapter) => state.harnesses.find((harness) => harness.adapter === adapter)?.name ?? adapter,
  );
}

export function NewTaskDialog({
  state,
  projectTask = null,
}: {
  state: UiState;
  projectTask?: ProjectTaskView | ProjectTaskSummary | null;
}) {
  const [title, setTitle] = useState(projectTask?.title ?? "");
  const seededObjective =
    projectTask && "objective" in projectTask ? projectTask.objective : "";
  const [objective, setObjective] = useState(seededObjective);
  const [risk, setRisk] = useState<Risk>("low");
  // Respect the project filters: when the user has focused on two
  // organisations, "New task" should not silently default to a hidden one. An
  // explicitly selected project still wins: the projects page can open the
  // composer for a project whose tab is filtered out.
  const visibleOptions = store.visibleProjects();
  const focusedProject =
    state.projectId !== "all" ? state.projects.find((project) => project.id === state.projectId) : null;
  const projectOptions =
    focusedProject && !visibleOptions.some((project) => project.id === focusedProject.id)
      ? [focusedProject, ...visibleOptions]
      : visibleOptions;
  const preferredProject = focusedProject?.id ?? projectOptions[0]?.id ?? state.projects[0]?.id ?? "";
  const [projectId, setProjectId] = useState(projectTask?.projectId ?? preferredProject);
  const [repoId, setRepoId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const attachments = useAttachments();
  const derivedProjectId = projectTask?.projectId ?? projectId;
  const derivedProject: ProjectView | null =
    state.projects.find((project) => project.id === derivedProjectId) ?? null;
  const harnessPolicy = projectHarnessPolicy(derivedProject?.configuration);
  const options = harnessOptions(state, harnessPolicy);
  const [harness, setHarness] = useState(() => preferredHarness(options, harnessPolicy));
  // Which profile the user picked, remembered per project+harness pair so a
  // switch back to the previous harness restores their choice instead of
  // silently re-applying (or losing) the project's account.
  const [profileSelection, setProfileSelection] = useState<{ key: string; value: string } | null>(null);
  // The chosen model is remembered per project+harness, so switching back
  // restores the user's explicit pick instead of silently resetting it.
  const [modelSelections, setModelSelections] = useState<Record<string, string>>({});
  // A project switch can invalidate the previous harness; fall back to the new
  // project's default rather than submitting a harness it does not allow.
  const selectedHarness = options.some((option) => option.value === harness)
    ? harness
    : preferredHarness(options, harnessPolicy);

  // Profiles belong to a harness; switching harness must not carry a stale one.
  const harnessView =
    selectedHarness === AUTO ? null : (state.harnesses.find((h) => h.adapter === selectedHarness) ?? null);
  const harnessProfiles = harnessView?.profiles ?? [];
  const profileKey = `${derivedProjectId}\u0000${selectedHarness}`;
  // Model selection is only meaningful for a concrete harness. `auto` routes
  // after this dialog closes, and scripted is the deterministic test double.
  const modelSelectionKey = `model:${profileKey}`;
  // An unset model stays unset: routing asks Jev for one from the live list.
  // Forcing the harness-default sentinel here would make automatic routing
  // unreachable for a concrete harness.
  const projectModel =
    selectedHarness === AUTO || selectedHarness === "scripted"
      ? ""
      : (projectHarnessModel(harnessPolicy, selectedHarness) ?? "");
  const selectedModel = modelSelections[modelSelectionKey] ?? projectModel;
  const modelCatalog =
    selectedHarness === AUTO || selectedHarness === "scripted"
      ? emptyHarnessModelCatalog("Choose a concrete harness to pick its model.")
      : (harnessView?.models ??
        emptyHarnessModelCatalog(`${harnessView?.name ?? selectedHarness} has not reported a live model list yet.`));
  const modelState =
    selectedHarness === AUTO || selectedHarness === "scripted" || !selectedModel
      ? null
      : modelSupport(selectedHarness, selectedModel, modelCatalog);
  const modelBlocked = modelState?.state === "unsupported";
  // A project can pin an imported account per harness. The composer starts on
  // it, while still letting the user choose another account or the ambient
  // config for this one task.
  const projectProfileId = (() => {
    if (selectedHarness === AUTO) return "";
    const assigned = projectHarnessAccount(harnessPolicy, selectedHarness);
    return assigned && harnessProfiles.some((profile) => profile.id === assigned) ? assigned : "";
  })();
  const selectedProfileId =
    profileSelection?.key === profileKey
      ? profileSelection.value === "" ||
        harnessProfiles.some((profile) => profile.id === profileSelection.value)
        ? profileSelection.value
        : ""
      : projectProfileId;
  const allowedNames = allowedHarnessNames(state, harnessPolicy);
  const repositories = derivedProject?.repositories ?? [];
  // A project can own several repositories. Keep the previous choice while it
  // still belongs to the selected project; otherwise start from the first.
  const selectedRepoId = repositories.some((repo) => repo.id === repoId)
    ? repoId
    : (repositories[0]?.id ?? "");

  const close = () => store.set({ composerOpen: false, composerTaskId: null });

  const submit = async () => {
    if (!title.trim()) {
      setError("A title is required.");
      return;
    }
    if (modelBlocked) {
      setError(modelState?.message ?? "Choose a model this harness currently reports.");
      return;
    }
    setBusy(true);
    setError(null);
    const res = await postCommand("task.create", {
      projectId: derivedProjectId || projectOptions[0]?.id || state.projects[0]?.id,
      repoId: selectedRepoId || undefined,
      title: title.trim(),
      objective: objective.trim(),
      risk,
      // `auto` decides the harness while routing. A concrete harness always
      // carries an explicit model (or the labelled harness-default sentinel);
      // an unset field is never sent as a silent provider default.
      adapter: selectedHarness === AUTO ? undefined : selectedHarness,
      model:
        selectedHarness === AUTO || selectedHarness === "scripted" ? undefined : selectedModel || undefined,
      profileId: selectedProfileId || undefined,
      projectTaskId: projectTask?.id,
      attachments: attachments.payload(),
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not create the task.");
      return;
    }
    if (projectTask) {
      // Spawning from the board keeps the board open and refreshes the card's
      // execution progress instead of dropping the user into the detail view.
      await store.refreshProjectTasks();
    } else {
      const newId = res.result?.workstreamId;
      if (newId) store.set({ selectedId: newId });
    }
    close();
  };

  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="modal" role="dialog" aria-label="New task">
        <div className="modal-head">
          <span>{projectTask ? "Spawn worker" : "New task"}</span>
          <button className="icon-btn" onClick={close} aria-label="Close">
            ×
          </button>
        </div>

        <div className="modal-body">
          <div className="field">
            <label htmlFor="task-title">Title</label>
            <input
              id="task-title"
              autoFocus
              value={title}
              placeholder="Add note normalisation helper"
              onChange={(e) => setTitle(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) void submit();
              }}
            />
          </div>

          <div className={`field drop-target ${attachments.dragging ? "drop-active" : ""}`} {...attachments.dropProps}>
            <div className="field-label-row">
              <label htmlFor="task-objective">Objective</label>
              <AttachButton
                inputRef={attachments.inputRef}
                onFiles={(files) => void attachments.add(files)}
                onPick={attachments.openPicker}
              />
            </div>
            <textarea
              id="task-objective"
              rows={3}
              value={objective}
              placeholder="What outcome should the agent produce? Acceptance criteria help. Drag images here or attach them for visual context."
              onChange={(e) => setObjective(e.target.value)}
              onPaste={attachments.onPaste}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) void submit();
              }}
            />
            <AttachmentStrip items={attachments.items} onRemove={attachments.remove} />
            <AttachmentError message={attachments.error} />
            {attachments.dragging && <div className="drop-hint">Drop images to attach</div>}
          </div>

          <div className="field-row">
            <div className="field">
              <label htmlFor="task-risk">Risk</label>
              <select id="task-risk" value={risk} onChange={(e) => setRisk(e.target.value as Risk)}>
                <option value="low">Low</option>
                <option value="medium">Medium</option>
                <option value="high">High — requires approval</option>
                <option value="critical">Critical — requires approval</option>
              </select>
            </div>

            <div className="field">
              <label htmlFor="task-model">Harness</label>
              <select
                id="task-model"
                value={selectedHarness}
                onChange={(e) => {
                  setHarness(e.target.value);
                }}
              >
                {options.map((m) => (
                  <option key={m.value} value={m.value}>
                    {m.label}
                  </option>
                ))}
              </select>
            </div>
          </div>

          {selectedHarness === AUTO ? (
            <div className="hint">
              Auto-routing chooses the harness when the task starts, so the model is chosen from that
              harness's live set at the same time.
            </div>
          ) : selectedHarness === "scripted" ? (
            <div className="hint">The scripted adapter is deterministic and does not use a model.</div>
          ) : (
            <div className="field">
              <ModelPicker
                id="task-model-choice"
                adapter={selectedHarness}
                catalog={modelCatalog}
                value={selectedModel}
                label="Model"
                disabled={busy}
                notSetLabel="Auto — let routing choose a model"
                onChange={(next) =>
                  setModelSelections((previous) => ({ ...previous, [modelSelectionKey]: next }))
                }
                onRefresh={() => store.refreshHarnessModels(selectedHarness)}
              />
              {!selectedModel ? (
                <p className="hint">
                  No model chosen. When the task starts, Jev picks one from this harness&apos;s live
                  list; if Jev is unavailable, Autopilot records the fallback and uses the harness
                  default.
                </p>
              ) : null}
            </div>
          )}

          {harnessPolicy.allowedHarnesses !== null ? (
            <div className="hint">
              {allowedNames.length > 0
                ? `Allowed by this project: ${allowedNames.join(", ")}.`
                : "This project has no harness assigned yet. Open its Harnesses tab to choose one."}
            </div>
          ) : null}

          {harnessProfiles.length > 0 && (
            <div className="field">
              <label htmlFor="task-profile">Harness config</label>
              <select
                id="task-profile"
                value={selectedProfileId}
                onChange={(e) => setProfileSelection({ key: profileKey, value: e.target.value })}
              >
                <option value="">Ambient config (whatever is on the machine)</option>
                {harnessProfiles.map((profile) => {
                  const instance = (harnessView?.instances ?? []).find((row) => row.profileId === profile.id);
                  const summary = instance ? usageSummary(instance.usage) : "";
                  return (
                    <option key={profile.id} value={profile.id}>
                      {profile.name}
                      {summary ? ` — ${summary}` : ""} ({profile.fileCount} files)
                    </option>
                  );
                })}
              </select>
              {projectProfileId && selectedProfileId === projectProfileId ? (
                <span className="hint">This project assigns this account to {harnessView?.name}.</span>
              ) : null}
            </div>
          )}

          {projectTask ? (
            <div className="field">
              <label>Project</label>
              <div className="derived-value">
                {derivedProject?.name ?? "Unknown project"}
                <span className="hint">Derived from the planning task</span>
              </div>
            </div>
          ) : projectOptions.length > 1 ? (
            <div className="field">
              <label htmlFor="task-project">Project</label>
              <select id="task-project" value={projectId} onChange={(e) => setProjectId(e.target.value)}>
                {projectOptions.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </div>
          ) : null}

          {repositories.length > 1 ? (
            <div className="field">
              <label htmlFor="task-repository">Repository</label>
              <select
                id="task-repository"
                value={selectedRepoId}
                onChange={(e) => setRepoId(e.target.value)}
              >
                {repositories.map((repo) => (
                  <option key={repo.id} value={repo.id}>
                    {repo.name}
                  </option>
                ))}
              </select>
            </div>
          ) : repositories.length === 1 ? (
            <div className="field">
              <label>Repository</label>
              <div className="derived-value">
                {repositories[0]!.name}
                <span className="hint">
                  {repositories[0]!.remoteUrl ?? "Local only"} · base{" "}
                  <span className="mono">{repositories[0]!.defaultBranch}</span>
                </span>
              </div>
            </div>
          ) : derivedProject ? (
            <div className="banner">
              This project has no repository yet. Open its settings and add one before creating a task.
            </div>
          ) : null}

          <div className="hint">
            {projectTask
              ? "This worker is linked back to the planning task, so its progress and result appear on the board. The objective is pre-filled but can be narrowed for this sub-task."
              : "Every run gets its own git worktree and branch."}{" "}
            High and critical risk tasks park in Needs Action until approved. Autopilot owns that gate —
            retries and follow-up runs keep it, and the harness is never asked mid-run.
          </div>

          {error && <div className="banner">{error}</div>}
        </div>

        <div className="modal-foot">
          <button className="btn" onClick={close}>
            Cancel
          </button>
          <button
            className="btn primary"
            disabled={busy || modelBlocked || (derivedProject != null && repositories.length === 0)}
            onClick={() => void submit()}
          >
            {busy ? "Creating…" : projectTask ? "Spawn worker" : "Create task"}
          </button>
        </div>
      </div>
    </div>
  );
}
