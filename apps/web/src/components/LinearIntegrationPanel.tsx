import { useEffect, useState } from "react";
import { projectTaskDelivery, type ProjectView } from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import { store } from "../lib/store";
import * as I from "./icons";

/**
 * The per-project Linear connection.
 *
 * This lives on the project's Integrations tab, next to the forge connections,
 * because it is project-scoped configuration rather than a setting that
 * belongs in the project-name/repository dialog. The command and storage stay
 * provider-neutral, so a second tracker can add its own panel here later.
 */
export function LinearIntegrationPanel({ project }: { project: ProjectView }) {
  const linear = project.integrations?.find((integration) => integration.provider === "linear") ?? null;
  const delivery = projectTaskDelivery(
    { externalSource: "linear" },
    project.integrations ?? [],
  );
  const linearConfig = (linear?.config ?? {}) as Record<string, unknown>;

  const [apiKey, setApiKey] = useState("");
  const [teamId, setTeamId] = useState(
    typeof linearConfig.teamId === "string" ? linearConfig.teamId : "",
  );
  const [assigneeId, setAssigneeId] = useState(
    typeof linearConfig.assigneeId === "string" ? linearConfig.assigneeId : "",
  );
  const [importIssues, setImportIssues] = useState(linearConfig.importIssues !== false);
  const [exportTasks, setExportTasks] = useState(linearConfig.exportTasks !== false);
  const [autoStart, setAutoStart] = useState(linearConfig.autoStart !== false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);

  // Switching projects clears a result banner from the previous project
  // without touching the form fields below.
  useEffect(() => {
    setError(null);
    setNote(null);
  }, [project.id]);

  // Reset the form when the project or the connection changes, not on every
  // snapshot refresh: a background sync must not wipe what the user is typing.
  // This deliberately does not clear the note, so "saved" survives the refresh
  // that creates the connection and changes its id.
  useEffect(() => {
    setApiKey("");
    const integration = project.integrations?.find((item) => item.provider === "linear") ?? null;
    const config = (integration?.config ?? {}) as Record<string, unknown>;
    setTeamId(typeof config.teamId === "string" ? config.teamId : "");
    setAssigneeId(typeof config.assigneeId === "string" ? config.assigneeId : "");
    setImportIssues(config.importIssues !== false);
    setExportTasks(config.exportTasks !== false);
    setAutoStart(config.autoStart !== false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [project.id, linear?.id]);

  const refresh = async () => {
    await store.refreshSnapshot();
    if (store.state.projectTasksLoaded) await store.refreshProjectTasks();
  };

  const save = async () => {
    if (!teamId.trim()) {
      setError("Enter the Linear team UUID this project should sync with.");
      return;
    }
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.integration.save", {
      projectId: project.id,
      ...(linear ? { integrationId: linear.id } : {}),
      provider: "linear",
      name: "Linear",
      enabled: true,
      config: {
        ...(apiKey.trim() ? { apiKey: apiKey.trim() } : {}),
        teamId: teamId.trim(),
        assigneeId: assigneeId.trim() || null,
        importIssues,
        exportTasks,
        autoStart,
      },
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not save the Linear connection.");
      return;
    }
    setApiKey("");
    await refresh();
    setNote(linear ? "Linear connection updated." : "Linear connection saved.");
  };

  const sync = async () => {
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.integration.sync", {
      projectId: project.id,
      ...(linear ? { integrationId: linear.id } : {}),
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not sync with Linear.");
      return;
    }
    await refresh();
    const errors = Array.isArray(res.result?.errors) ? res.result.errors : [];
    setNote(
      errors.length > 0
        ? `Synced with ${errors.length} issue error${errors.length === 1 ? "" : "s"}: ${String(errors[0])}`
        : "Linear sync complete.",
    );
  };

  const remove = async () => {
    if (!linear) return;
    if (
      typeof window !== "undefined" &&
      !window.confirm("Remove this project's Linear connection? Existing tickets stay on the board.")
    ) {
      return;
    }
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.integration.delete", {
      projectId: project.id,
      integrationId: linear.id,
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not remove the Linear connection.");
      return;
    }
    await refresh();
    setNote("Linear connection removed.");
  };

  return (
    <div className="project-integration">
      <div className="project-detail-panel-head">
        <span>Linear</span>
        <span className="grow" />
        <span
          className={`pill ${
            linear?.status.state === "error" ? "failed" : linear?.configured ? "done" : "backlog"
          }`}
        >
          {linear
            ? linear.status.state === "error"
              ? "Sync error"
              : linear.configured
                ? "Connected"
                : "Configured"
            : "Not connected"}
        </span>
      </div>
      <div className="hint">
        Two-way ticket sync: Linear issues appear on this project&apos;s board, and edits here push back.
        Moving a card to In Progress in our planner claims the ticket and starts an agent; a status change
        made in Linear updates the card but never starts one.
      </div>
      <div className="hint">
        <strong>Delivery source of truth:</strong> {delivery.label}
        {delivery.reason ? ` — ${delivery.reason}` : ""}
      </div>

      <div className="field-row">
        <div className="field">
          <label htmlFor="linear-team">Linear team UUID</label>
          <input
            id="linear-team"
            value={teamId}
            placeholder="00000000-0000-0000-0000-000000000000"
            onChange={(event) => setTeamId(event.target.value)}
          />
          <span className="hint">
            The team&apos;s id from Linear settings, not its short key (for example ENG).
          </span>
        </div>
        <div className="field">
          <label htmlFor="linear-assignee">Claim as (user id)</label>
          <input
            id="linear-assignee"
            value={assigneeId}
            placeholder="Optional — defaults to the API token owner"
            onChange={(event) => setAssigneeId(event.target.value)}
          />
        </div>
      </div>
      <div className="field">
        <label htmlFor="linear-key">Linear API key</label>
        <input
          id="linear-key"
          type="password"
          value={apiKey}
          placeholder={
            linearConfig.hasApiKey || linear?.configured
              ? "Saved — leave blank to keep the existing key"
              : "lin_api_… (or set LINEAR_API_KEY)"
          }
          onChange={(event) => setApiKey(event.target.value)}
        />
      </div>
      <div className="project-integration-toggles">
        <label className="filter-toggle">
          <input
            type="checkbox"
            checked={importIssues}
            onChange={(event) => setImportIssues(event.target.checked)}
          />
          <span>
            Import Linear issues
            <span className="hint">Every issue in the team is imported, across all pages.</span>
          </span>
        </label>
        <label className="filter-toggle">
          <input
            type="checkbox"
            checked={exportTasks}
            onChange={(event) => setExportTasks(event.target.checked)}
          />
          <span>
            Create Linear issues for local tasks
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
            <span className="hint">Only a move in this planner starts work, after claiming the ticket.</span>
          </span>
        </label>
      </div>

      {linear?.lastSyncedAt ? (
        <div className="hint">
          Last synced {linear.lastSyncedAt}
          {linear.status.stats
            ? ` · ${linear.status.stats.imported ?? 0} imported, ${linear.status.stats.pushedToRemote ?? 0} pushed`
            : ""}
        </div>
      ) : null}
      {linear?.status.message ? <div className="banner">{linear.status.message}</div> : null}
      {note ? <div className="banner neutral">{note}</div> : null}
      {error ? <div className="banner">{error}</div> : null}

      <div className="project-integration-foot">
        {linear ? (
          <button className="btn danger" disabled={busy} onClick={() => void remove()}>
            Remove connection
          </button>
        ) : null}
        <span className="grow" />
        {linear ? (
          <button className="btn" disabled={busy} onClick={() => void sync()}>
            <I.IconRefresh size={12} />
            {busy ? "Working…" : "Sync now"}
          </button>
        ) : null}
        <button className="btn primary" disabled={busy} onClick={() => void save()}>
          {linear ? "Save connection" : "Connect Linear"}
        </button>
      </div>
    </div>
  );
}
