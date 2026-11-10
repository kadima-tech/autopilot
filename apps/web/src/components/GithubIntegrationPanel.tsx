import { useEffect, useMemo, useState } from "react";
import { projectTaskDelivery, type ProjectView } from "@autopilot/contracts";
import {
  fetchGithubOAuthStatus,
  fetchGithubRepositories,
  postCommand,
  type GithubRepository,
} from "../lib/api";
import { store } from "../lib/store";
import { GithubReconnect } from "./GithubReconnect";
import * as I from "./icons";

/**
 * The per-project GitHub Issues connection.
 *
 * GitHub is a second tracker behind the same project-scoped integration model
 * as Linear. It owns one repository and one credential, obtained through
 * GitHub's OAuth device flow rather than pasted in as a personal token. After
 * authorization the server lists the repositories the account can see, so the
 * repository is selected (and searched) instead of typed as an `owner/name`
 * string; the board and workstream model are unchanged.
 */
export function GithubIntegrationPanel({ project }: { project: ProjectView }) {
  const github = project.integrations?.find((integration) => integration.provider === "github") ?? null;
  const delivery = projectTaskDelivery(
    { externalSource: "github" },
    project.integrations ?? [],
  );
  const githubConfig = (github?.config ?? {}) as Record<string, unknown>;

  const [repository, setRepository] = useState(
    typeof githubConfig.repository === "string" ? githubConfig.repository : "",
  );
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
  const [oauthAvailable, setOauthAvailable] = useState<boolean | null>(null);
  const [repositories, setRepositories] = useState<GithubRepository[]>([]);
  const [repositoryQuery, setRepositoryQuery] = useState("");
  const [repositoryPickerOpen, setRepositoryPickerOpen] = useState(false);
  const [loadingRepositories, setLoadingRepositories] = useState(false);
  const [repositoriesLoaded, setRepositoriesLoaded] = useState(false);
  const [repositoriesTruncated, setRepositoriesTruncated] = useState(false);

  const tokenSource =
    typeof githubConfig.tokenSource === "string" ? githubConfig.tokenSource : null;
  const oauthLogin =
    typeof githubConfig.oauthLogin === "string" ? githubConfig.oauthLogin : null;
  const oauthScopes = Array.isArray(githubConfig.oauthScopes)
    ? githubConfig.oauthScopes.map(String)
    : [];
  const hasToken = githubConfig.hasToken === true;
  const authState = github?.auth?.state ?? (hasToken ? "connected" : "disconnected");
  const needsReauth = authState === "needs_reauth";
  const reconnectDisabled = oauthAvailable === false || busy;
  const reconnectDisabledHint =
    oauthAvailable === false
      ? "Set GITHUB_OAUTH_CLIENT_ID in the checkout's .env and enable Device Flow on that OAuth App."
      : null;

  const filteredRepositories = useMemo(() => {
    const query = repositoryQuery.trim().toLowerCase();
    if (!query) return repositories;
    return repositories.filter(
      (repo) =>
        repo.fullName.toLowerCase().includes(query) ||
        (repo.description ?? "").toLowerCase().includes(query),
    );
  }, [repositories, repositoryQuery]);

  const refresh = async () => {
    await store.refreshSnapshot();
    if (store.state.projectTasksLoaded) await store.refreshProjectTasks();
  };

  const connectionConfig = (repositoryOverride?: string) => {
    const value = (repositoryOverride ?? repository).trim();
    return {
      ...(value ? { repository: value } : {}),
      assigneeLogin: assigneeLogin.trim() || null,
      excludeLabels: excludeLabels
        .split(",")
        .map((label) => label.trim())
        .filter(Boolean),
      importIssues,
      exportTasks,
      autoStart,
    };
  };

  /** Load the account's repositories from GitHub once, then filter locally. */
  const loadRepositories = async (options: { open?: boolean } = {}) => {
    setLoadingRepositories(true);
    setError(null);
    const res = await fetchGithubRepositories(project.id, {
      ...(github ? { integrationId: github.id } : {}),
    });
    setLoadingRepositories(false);
    if (!res.ok) {
      setError(res.error);
      // A rejected credential is recorded by the server; refresh so the
      // needs-reauthorization banner (and its reconnect action) appears in place.
      await refresh();
      return;
    }
    setRepositories(res.repositories);
    setRepositoriesTruncated(res.truncated);
    setRepositoriesLoaded(true);
    if (options.open !== false) setRepositoryPickerOpen(true);
  };

  useEffect(() => {
    setError(null);
    setNote(null);
  }, [project.id]);

  // Reset the form when the project or the connection changes, not on every
  // snapshot refresh: a background sync must not wipe what the user is typing.
  useEffect(() => {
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
    setRepositories([]);
    setRepositoryQuery("");
    setRepositoryPickerOpen(false);
    setRepositoriesLoaded(false);
    setRepositoriesTruncated(false);
    if (config.oauthAvailable !== undefined) {
      setOauthAvailable(config.oauthAvailable !== false);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [project.id, github?.id]);

  // An unconnected project has no integration row carrying `oauthAvailable`.
  // Ask the server, so the panel reflects the `.env` the API actually loaded
  // instead of making the button look disabled when the client id is present.
  useEffect(() => {
    let cancelled = false;
    void fetchGithubOAuthStatus().then((status) => {
      if (!cancelled) setOauthAvailable(status.available);
    });
    return () => {
      cancelled = true;
    };
  }, [project.id]);

  // Once authorization stores a token but no repository is linked, open the
  // picker and read the account's repositories. Reconnects keep the linked
  // repository, so this only runs for a connection that still needs one.
  useEffect(() => {
    if (!github || !hasToken || repository || repositoriesLoaded) return;
    void loadRepositories({ open: true });
    // The loader closes over the current project/integration; re-running on
    // every render would duplicate GitHub requests.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [github?.id, hasToken, repository, repositoriesLoaded, project.id]);

  const validRepository = () => {
    if (/^[^/\s]+\/[^/\s]+$/.test(repository.trim())) return true;
    setError(
      hasToken
        ? "Choose a repository from the picker before saving this connection."
        : "Connect GitHub, then choose a repository for this project.",
    );
    return false;
  };

  const save = async () => {
    if (!validRepository()) return;
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.integration.save", {
      projectId: project.id,
      ...(github ? { integrationId: github.id } : {}),
      provider: "github",
      name: "GitHub Issues",
      enabled: true,
      config: connectionConfig(),
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not save the GitHub Issues connection.");
      return;
    }
    await refresh();
    setNote(github ? "GitHub Issues connection updated." : "GitHub Issues connection saved.");
  };

  const chooseRepository = async (repo: GithubRepository) => {
    if (!github) {
      setError("Connect GitHub before choosing a repository.");
      return;
    }
    setRepository(repo.fullName);
    setRepositoryPickerOpen(false);
    setRepositoryQuery("");
    setBusy(true);
    setError(null);
    setNote(null);
    // Choosing a repository is the point of the flow, so persist it
    // immediately; the remaining toggles still save through the footer.
    const res = await postCommand("project.integration.save", {
      projectId: project.id,
      integrationId: github.id,
      provider: "github",
      name: "GitHub Issues",
      enabled: true,
      config: connectionConfig(repo.fullName),
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not link that GitHub repository.");
      return;
    }
    await refresh();
    setNote(`Linked ${repo.fullName}.`);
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
      await refresh();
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
            needsReauth || github?.status.state === "error"
              ? "failed"
              : github?.configured
                ? "done"
                : hasToken
                  ? "planned"
                  : "backlog"
          }`}
        >
          {github
            ? needsReauth
              ? "Needs reauthorization"
              : github.status.state === "error"
                ? "Sync error"
                : github.configured
                  ? "Connected"
                  : hasToken
                    ? "Choose repository"
                    : "Needs setup"
            : "Not connected"}
        </span>
      </div>
      <div className="hint">
        Two-way issue sync for one repository: issues appear on this project&apos;s board, and edits here
        push title, body, open/closed state and assignment back. Pull requests and excluded labels are
        skipped. Moving a card to In Progress claims the issue and starts an agent; a change made on
        GitHub updates the card but never starts one.
      </div>
      <div className="hint">
        <strong>Delivery source of truth:</strong> {delivery.label}
        {delivery.reason ? ` — ${delivery.reason}` : ""}
      </div>
      {needsReauth ? (
        <div className="banner">
          <div>
            <strong>GitHub needs reauthorization.</strong>{" "}
            {github?.auth?.message ??
              "The saved credential was rejected. Reconnect to resume issue sync and delivery."}
          </div>
          <GithubReconnect
            projectId={project.id}
            {...(github ? { integrationId: github.id } : {})}
            config={connectionConfig()}
            label="Reconnect GitHub"
            disabled={reconnectDisabled}
            disabledHint={reconnectDisabledHint}
            onReconnected={(message) => {
              setError(null);
              setNote(message);
            }}
          />
        </div>
      ) : null}

      <div className="field-row">
        <div className="field">
          <label>Repository</label>
          <div className="github-repository-selected">
            <span className={repository ? "mono" : "hint"}>
              {repository || (hasToken ? "No repository linked yet" : "Connect GitHub to choose one")}
            </span>
            {hasToken ? (
              <button
                type="button"
                className="btn"
                disabled={busy || loadingRepositories}
                onClick={() => {
                  if (repositoriesLoaded) setRepositoryPickerOpen(true);
                  else void loadRepositories({ open: true });
                }}
              >
                {repository ? "Change" : "Choose repository"}
              </button>
            ) : null}
          </div>
          <span className="hint">
            {hasToken
              ? "Search the repositories your GitHub account can access; no owner/name needs to be typed."
              : "Authorize Autopilot first; the repository picker appears after the connection completes."}
          </span>
        </div>
        <div className="field">
          <label htmlFor="github-assignee">Claim as (login)</label>
          <input
            id="github-assignee"
            value={assigneeLogin}
            placeholder="Optional — defaults to the connected account"
            onChange={(event) => setAssigneeLogin(event.target.value)}
          />
        </div>
      </div>

      {repositoryPickerOpen ? (
        <div className="github-repository-picker">
          <div className="github-repository-search">
            <I.IconSearch size={13} />
            <input
              autoFocus
              value={repositoryQuery}
              placeholder="Search repositories…"
              aria-label="Search GitHub repositories"
              onChange={(event) => setRepositoryQuery(event.target.value)}
            />
          </div>
          {loadingRepositories ? (
            <div className="hint">Loading repositories from GitHub…</div>
          ) : filteredRepositories.length > 0 ? (
            <div className="github-repository-list" role="listbox" aria-label="GitHub repositories">
              {filteredRepositories.map((repo) => (
                <button
                  key={repo.fullName}
                  type="button"
                  role="option"
                  aria-selected={repo.fullName === repository}
                  className="github-repository-option"
                  data-selected={repo.fullName === repository}
                  disabled={busy}
                  onClick={() => void chooseRepository(repo)}
                >
                  <span className="github-repository-option-name mono">{repo.fullName}</span>
                  <span className="github-repository-option-meta">
                    <span>{repo.private ? "Private" : "Public"}</span>
                    {repo.defaultBranch ? <span>{repo.defaultBranch}</span> : null}
                  </span>
                  {repo.description ? (
                    <span className="github-repository-option-description">{repo.description}</span>
                  ) : null}
                </button>
              ))}
            </div>
          ) : (
            <div className="hint">
              {repositoriesLoaded
                ? "No repositories match that search."
                : "No repositories were returned for this account."}
            </div>
          )}
          {repositoriesTruncated ? (
            <span className="hint">
              Showing the first 1,000 repositories; refine the search to narrow the list.
            </span>
          ) : null}
          <div className="project-integration-oauth-actions">
            <button
              type="button"
              className="btn"
              disabled={loadingRepositories}
              onClick={() => void loadRepositories({ open: true })}
            >
              Refresh
            </button>
            <button
              type="button"
              className="btn"
              disabled={loadingRepositories}
              onClick={() => setRepositoryPickerOpen(false)}
            >
              Cancel
            </button>
          </div>
        </div>
      ) : null}

      <div className="field">
        <label>GitHub account</label>
        {tokenSource === "oauth" && oauthLogin ? (
          <div className="hint">
            Connected as <span className="mono">@{oauthLogin}</span>
            {oauthScopes.length > 0 ? ` · scopes: ${oauthScopes.join(", ")}` : ""}
          </div>
        ) : hasToken ? (
          <div className="hint">
            This connection uses a saved access token. Reconnect with GitHub to replace it with an
            OAuth token.
          </div>
        ) : (
          <div className="hint">
            Authorize Autopilot in the browser. No personal access token needs to be copied here.
          </div>
        )}
        {needsReauth ? (
          <div className="hint">
            Reauthorize with the reconnect action above to restore the saved credential and resume
            sync.
          </div>
        ) : (
          <GithubReconnect
            projectId={project.id}
            {...(github ? { integrationId: github.id } : {})}
            config={connectionConfig()}
            label={hasToken ? "Reconnect with GitHub" : "Connect with GitHub"}
            disabled={reconnectDisabled}
            disabledHint={reconnectDisabledHint}
            onReconnected={(message) => {
              setError(null);
              setNote(message);
            }}
          />
        )}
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
      {github?.status.message && !needsReauth ? (
        <div className="banner">{github.status.message}</div>
      ) : null}
      {note ? <div className="banner neutral">{note}</div> : null}
      {error ? <div className="banner">{error}</div> : null}

      <div className="project-integration-foot">
        {github ? (
          <button className="btn danger" disabled={busy} onClick={() => void remove()}>
            Remove connection
          </button>
        ) : null}
        <span className="grow" />
        {github?.configured ? (
          <button className="btn" disabled={busy} onClick={() => void sync()}>
            <I.IconRefresh size={12} />
            {busy ? "Working…" : "Sync now"}
          </button>
        ) : null}
        <button className="btn" disabled={busy} onClick={() => void save()}>
          {github ? "Save connection" : "Save settings"}
        </button>
      </div>
    </div>
  );
}
