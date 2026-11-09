import { useEffect, useState } from "react";
import type { ProjectView } from "@autopilot/contracts";
import {
  pollGithubOAuth,
  postCommand,
  startGithubOAuth,
  type GithubOAuthFlow,
} from "../lib/api";
import { store } from "../lib/store";
import * as I from "./icons";

/**
 * The per-project GitHub Issues connection.
 *
 * GitHub is a second tracker behind the same project-scoped integration model
 * as Linear. It owns one repository and one credential, obtained through
 * GitHub's OAuth device flow rather than pasted in as a personal token; the
 * board and workstream model are unchanged.
 */
export function GithubIntegrationPanel({ project }: { project: ProjectView }) {
  const github = project.integrations?.find((integration) => integration.provider === "github") ?? null;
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
  const [oauthFlow, setOauthFlow] = useState<GithubOAuthFlow | null>(null);

  const tokenSource =
    typeof githubConfig.tokenSource === "string" ? githubConfig.tokenSource : null;
  const oauthLogin =
    typeof githubConfig.oauthLogin === "string" ? githubConfig.oauthLogin : null;
  const oauthScopes = Array.isArray(githubConfig.oauthScopes)
    ? githubConfig.oauthScopes.map(String)
    : [];
  // An unconnected project has no config to inspect; the server gives the
  // actionable error when the client id is missing.
  const oauthAvailable = github ? githubConfig.oauthAvailable !== false : true;

  useEffect(() => {
    setError(null);
    setNote(null);
    setOauthFlow(null);
  }, [project.id]);

  // Reset the form when the project or the connection changes, not on every
  // snapshot refresh: a background sync must not wipe what the user is typing.
  useEffect(() => {
    setOauthFlow(null);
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

  /**
   * Poll GitHub only while this panel has an active device flow. Polling is
   * driven by the open tab, so closing it stops the traffic; the device code
   * expires on its own.
   */
  useEffect(() => {
    if (!oauthFlow) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const tick = async () => {
      const result = await pollGithubOAuth(project.id, oauthFlow.flowId);
      if (cancelled) return;
      if (!result.ok) {
        setError(result.error);
        setOauthFlow(null);
        return;
      }
      if (result.poll.state === "complete") {
        setOauthFlow(null);
        setNote(
          result.poll.login
            ? `Connected to GitHub as @${result.poll.login}.`
            : "Connected to GitHub.",
        );
        await store.refreshSnapshot();
        if (store.state.projectTasksLoaded) await store.refreshProjectTasks();
        return;
      }
      if (result.poll.state === "error") {
        setError(result.poll.error);
        setOauthFlow(null);
        return;
      }
      const seconds = Math.max(5, Number(result.poll.intervalSeconds) || 5);
      timer = setTimeout(() => void tick(), seconds * 1000);
    };
    timer = setTimeout(() => void tick(), Math.max(5, oauthFlow.intervalSeconds) * 1000);
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
    // The flow id is the identity of one attempt; interval updates come back in
    // the poll result instead of changing the effect.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [oauthFlow?.flowId, project.id]);

  const refresh = async () => {
    await store.refreshSnapshot();
    if (store.state.projectTasksLoaded) await store.refreshProjectTasks();
  };

  const connectionConfig = () => ({
    repository: repository.trim(),
    assigneeLogin: assigneeLogin.trim() || null,
    excludeLabels: excludeLabels
      .split(",")
      .map((label) => label.trim())
      .filter(Boolean),
    importIssues,
    exportTasks,
    autoStart,
  });

  const validRepository = () => {
    if (/^[^/\s]+\/[^/\s]+$/.test(repository.trim())) return true;
    setError('Enter the repository as "owner/name", for example acme/checkout.');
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

  const connect = async () => {
    if (!validRepository()) return;
    setBusy(true);
    setError(null);
    setNote(null);
    setOauthFlow(null);
    const res = await startGithubOAuth(project.id, {
      ...(github ? { integrationId: github.id } : {}),
      config: connectionConfig(),
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error);
      return;
    }
    setOauthFlow(res.flow);
    setNote(`Enter the code ${res.flow.userCode} on GitHub to finish connecting.`);
    if (typeof window !== "undefined") {
      window.open(res.flow.verificationUri, "_blank", "noopener,noreferrer");
    }
  };

  const cancelOauth = () => {
    setOauthFlow(null);
    setNote("GitHub connection cancelled.");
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
            placeholder="Optional — defaults to the connected account"
            onChange={(event) => setAssigneeLogin(event.target.value)}
          />
        </div>
      </div>
      <div className="field">
        <label>GitHub account</label>
        {tokenSource === "oauth" && oauthLogin ? (
          <div className="hint">
            Connected as <span className="mono">@{oauthLogin}</span>
            {oauthScopes.length > 0 ? ` · scopes: ${oauthScopes.join(", ")}` : ""}
          </div>
        ) : githubConfig.hasToken ? (
          <div className="hint">
            This connection uses a saved access token. Reconnect with GitHub to replace it with an
            OAuth token.
          </div>
        ) : (
          <div className="hint">
            Authorize Autopilot in the browser. No personal access token needs to be copied here.
          </div>
        )}
        {oauthFlow ? (
          <div className="banner neutral project-integration-oauth">
            <div>
              Enter this code on GitHub: <span className="mono">{oauthFlow.userCode}</span>
            </div>
            <div>
              <a href={oauthFlow.verificationUri} target="_blank" rel="noreferrer">
                Open GitHub device authorization
              </a>
            </div>
            <div className="hint">Waiting for approval… this panel checks automatically.</div>
            <div className="project-integration-oauth-actions">
              <button className="btn" disabled={busy} onClick={cancelOauth}>
                Cancel
              </button>
            </div>
          </div>
        ) : (
          <div className="project-integration-oauth-actions">
            <button
              className="btn primary"
              disabled={busy || !oauthAvailable}
              onClick={() => void connect()}
            >
              {github?.configured ? "Reconnect with GitHub" : "Connect with GitHub"}
            </button>
            {!oauthAvailable ? (
              <span className="hint">
                Set <span className="mono">GITHUB_OAUTH_CLIENT_ID</span> and enable Device Flow on
                that OAuth App.
              </span>
            ) : null}
          </div>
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
        <button className="btn" disabled={busy} onClick={() => void save()}>
          {github ? "Save connection" : "Save settings"}
        </button>
      </div>
    </div>
  );
}
