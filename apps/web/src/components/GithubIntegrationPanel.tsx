import { useEffect, useState } from "react";
import type { ProjectView } from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import { store } from "../lib/store";
import * as I from "./icons";

/**
 * The per-project GitHub Issues connection.
 *
 * GitHub is a second tracker behind the same project-scoped integration model
 * as Linear. It owns one repository and one token; the board and workstream
 * model are unchanged.
 */
export function GithubIntegrationPanel({ project }: { project: ProjectView }) {
  const github = project.integrations?.find((integration) => integration.provider === "github") ?? null;
  const githubConfig = (github?.config ?? {}) as Record<string, unknown>;

  const [repository, setRepository] = useState(
    typeof githubConfig.repository === "string" ? githubConfig.repository : "",
  );
  const [token, setToken] = useState("");
  const [assigneeLogin, setAssigneeLogin] = useState(
    typeof githubConfig.assigneeLogin === "string" ? githubConfig.assigneeLogin : "",
  );
  const [excludeLabels, setExcludeLabels] = useState(
    Array.isArray(githubConfig.excludeLabels) ? githubConfig.excludeLabels.join(", ") : "",
  );
  const [importIssues, setImportIssues] = useState(githubConfig.importIssues !== false);
  const [exportTasks, setExportTasks] = useState(githubConfig.exportTasks !== false);
  const [autoStart, setAutoStart] = useState(githubConfig.autoStart !== false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    setError(null);
    setNote(null);
  }, [project.id]);

  // Reset the form when the project or the connection changes, not on every
  // snapshot refresh: a background sync must not wipe what the user is typing.
  useEffect(() => {
    setToken("");
    const integration = project.integrations?.find((item) => item.provider === "github") ?? null;
    const config = (integration?.config ?? {}) as Record<string, unknown>;
    setRepository(typeof config.repository === "string" ? config.repository : "");
    setAssigneeLogin(typeof config.assigneeLogin === "string" ? config.assigneeLogin : "");
    setExcludeLabels(
      Array.isArray(config.excludeLabels) ? config.excludeLabels.join(", ") : "",
    );
    setImportIssues(config.importIssues !== false);
    setExportTasks(config.exportTasks !== false);
    setAutoStart(config.autoStart !== false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [project.id, github?.id]);

  const refresh = async () => {
    await store.refreshSnapshot();
    if (store.state.projectTasksLoaded) await store.refreshProjectTasks();
  };

  const save = async () => {
    const value = repository.trim();
    if (!/^[^/\s]+\/[^/\s]+$/.test(value)) {
      setError('Enter the repository as "owner/name", for example acme/checkout.');
      return;
    }
    setBusy(true);
    setError(null);
    setNote(null);
    const labels = excludeLabels
      .split(",")
      .map((label) => label.trim())
      .filter(Boolean);
    const res = await postCommand("project.integration.save", {
      projectId: project.id,
      ...(github ? { integrationId: github.id } : {}),
      provider: "github",
      name: "GitHub Issues",
      enabled: true,
      config: {
        ...(token.trim() ? { token: token.trim() } : {}),
        repository: value,
        assigneeLogin: assigneeLogin.trim() || null,
        excludeLabels: labels,
        importIssues,
        exportTasks,
        autoStart,
      },
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not save the GitHub Issues connection.");
      return;
    }
    setToken("");
    await refresh();
    setNote(github ? "GitHub Issues connection updated." : "GitHub Issues connection saved.");
  };

  const sync = async () => {
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.integration.sync", {
      projectId: project.id,
      ...(github ? { integrationId: github.id } : {}),
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not sync with GitHub Issues.");
      return;
    }
    await refresh();
    const errors = Array.isArray(res.result?.errors) ? res.result.errors : [];
    setNote(
      errors.length > 0
        ? `Synced with ${errors.length} issue error${errors.length === 1 ? "" : "s"}: ${String(errors[0])}`
        : "GitHub Issues sync complete.",
    );
  };

  const remove = async () => {
    if (!github) return;
    if (
      typeof window !== "undefined" &&
      !window.confirm("Remove this project's GitHub Issues connection? Existing issues stay on the board.")
    ) {
      return;
    }
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.integration.delete", {
      projectId: project.id,
      integrationId: github.id,
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not remove the GitHub Issues connection.");
      return;
    }
    await refresh();
    setNote("GitHub Issues connection removed.");
  };

  return (
    <div className="project-integration">
      <div className="project-detail-panel-head">
        <span>GitHub Issues</span>
        <span className="grow" />
        <span
          className={`pill ${
            github?.status.state === "error" ? "failed" : github?.configured ? "done" : "backlog"
          }`}
        >
          {github
            ? github.status.state === "error"
              ? "Sync error"
              : github.configured
                ? "Connected"
                : "Configured"
            : "Not connected"}
        </span>
      </div>
      <div className="hint">
        Two-way issue sync for one repository: issues appear on this project&apos;s board, and edits here
        push title, body, open/closed state and assignment back. Pull requests and excluded labels are
        skipped. Moving a card to In Progress claims the issue and starts an agent; a change made on
        GitHub updates the card but never starts one.
      </div>

      <div className="field-row">
        <div className="field">
          <label htmlFor="github-repository">Repository</label>
          <input
            id="github-repository"
            value={repository}
            placeholder="owner/name"
            onChange={(event) => setRepository(event.target.value)}
          />
          <span className="hint">The repository whose issues this project owns.</span>
        </div>
        <div className="field">
          <label htmlFor="github-assignee">Claim as (login)</label>
          <input
            id="github-assignee"
            value={assigneeLogin}
            placeholder="Optional — defaults to the token owner"
            onChange={(event) => setAssigneeLogin(event.target.value)}
          />
        </div>
      </div>
      <div className="field">
        <label htmlFor="github-token">GitHub token</label>
        <input
          id="github-token"
          type="password"
          value={token}
          placeholder={
            githubConfig.hasToken || github?.configured
              ? "Saved — leave blank to keep the existing token"
              : "ghp_… (or set GITHUB_TOKEN)"
          }
          onChange={(event) => setToken(event.target.value)}
        />
        <span className="hint">
          Classic token: <span className="mono">repo</span> (or{" "}
          <span className="mono">public_repo</span> for public repositories). Fine-grained token:
          Issues read/write and Metadata read.
        </span>
      </div>
      <div className="field">
        <label htmlFor="github-exclude">Excluded labels</label>
        <input
          id="github-exclude"
          value={excludeLabels}
          placeholder="wontfix, duplicate"
          onChange={(event) => setExcludeLabels(event.target.value)}
        />
        <span className="hint">Comma-separated. Issues carrying any of these labels are not imported.</span>
      </div>
      <div className="project-integration-toggles">
        <label className="filter-toggle">
          <input
            type="checkbox"
            checked={importIssues}
            onChange={(event) => setImportIssues(event.target.checked)}
          />
          <span>
            Import GitHub issues
            <span className="hint">New issues are imported across all pages, up to the polling cap.</span>
          </span>
        </label>
        <label className="filter-toggle">
          <input
            type="checkbox"
            checked={exportTasks}
            onChange={(event) => setExportTasks(event.target.checked)}
          />
          <span>
            Create GitHub issues for local tasks
            <span className="hint">Local cards without a ticket are exported on the next sync.</span>
          </span>
        </label>
        <label className="filter-toggle">
          <input
            type="checkbox"
            checked={autoStart}
            onChange={(event) => setAutoStart(event.target.checked)}
          />
          <span>
            Start an agent on In Progress
            <span className="hint">Only a move in this planner starts work, after claiming the issue.</span>
          </span>
        </label>
      </div>

      {github?.lastSyncedAt ? (
        <div className="hint">
          Last synced {github.lastSyncedAt}
          {github.status.stats
            ? ` · ${github.status.stats.imported ?? 0} imported, ${github.status.stats.pushedToRemote ?? 0} pushed`
            : ""}
        </div>
      ) : null}
      {github?.status.message ? <div className="banner">{github.status.message}</div> : null}
      {note ? <div className="banner neutral">{note}</div> : null}
      {error ? <div className="banner">{error}</div> : null}

      <div className="project-integration-foot">
        {github ? (
          <button className="btn danger" disabled={busy} onClick={() => void remove()}>
            Remove connection
          </button>
        ) : null}
        <span className="grow" />
        {github ? (
          <button className="btn" disabled={busy} onClick={() => void sync()}>
            <I.IconRefresh size={12} />
            {busy ? "Working…" : "Sync now"}
          </button>
        ) : null}
        <button className="btn primary" disabled={busy} onClick={() => void save()}>
          {github ? "Save connection" : "Connect GitHub"}
        </button>
      </div>
    </div>
  );
}
