import { useEffect, useMemo, useState } from "react";
import type { ConductorImportStatus, ConductorProjectCandidate } from "@autopilot/contracts";
import { postCommand, relativeTime } from "../lib/api";
import { store } from "../lib/store";
import * as I from "./icons";

interface Props {
  open: boolean;
}

function candidateLabel(candidate: ConductorProjectCandidate): string {
  const bits = [candidate.organization ?? "Local"];
  if (candidate.openWorkspaceCount > 0) bits.push(`${candidate.openWorkspaceCount} open`);
  bits.push(`${candidate.workspaceCount} workspace${candidate.workspaceCount === 1 ? "" : "s"}`);
  if (candidate.hidden) bits.push("hidden in Conductor");
  return bits.join(" · ");
}

/**
 * Import is repository-level in the catalog, but the result is a project with
 * one repository. Conductor's workspaces are worktrees; the project is the
 * container that can gain more repositories later. The open-workspace count is
 * carried over so "actively working on" is useful immediately, before any
 * Autopilot run.
 */
export function ImportProjectsDialog({ open }: Props) {
  const [status, setStatus] = useState<ConductorImportStatus | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");

  const close = () => store.set({ importOpen: false });

  const load = async () => {
    setLoading(true);
    setError(null);
    setNote(null);
    try {
      const res = await fetch("/api/import/conductor");
      const data = (await res.json()) as ConductorImportStatus;
      setStatus(data);
      const defaults = data.candidates
        .filter((candidate) => !candidate.alreadyImported && candidate.available && !candidate.hidden)
        .map((candidate) => candidate.externalId);
      setSelected(new Set(defaults));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (open) void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !busy && !syncing) close();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, busy, syncing]);

  const candidates = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (status?.candidates ?? []).filter((candidate) => {
      if (!q) return true;
      return `${candidate.name} ${candidate.organization ?? "Local"} ${candidate.rootPath ?? ""}`
        .toLowerCase()
        .includes(q);
    });
  }, [status, query]);

  const selectable = (candidate: ConductorProjectCandidate) => candidate.available && !candidate.alreadyImported;

  const grouped = useMemo(() => {
    const groups = new Map<string, ConductorProjectCandidate[]>();
    for (const candidate of candidates) {
      const org = candidate.organization ?? "Local";
      groups.set(org, [...(groups.get(org) ?? []), candidate]);
    }
    return [...groups.entries()].sort((a, b) => a[0].localeCompare(b[0]));
  }, [candidates]);

  const toggle = (id: string) => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const selectAll = () => setSelected(new Set((status?.candidates ?? []).filter(selectable).map((c) => c.externalId)));
  const selectActive = () =>
    setSelected(
      new Set(
        (status?.candidates ?? [])
          .filter((candidate) => selectable(candidate) && candidate.openWorkspaceCount > 0)
          .map((candidate) => candidate.externalId),
      ),
    );
  const selectNone = () => setSelected(new Set());

  const submit = async () => {
    if (selected.size === 0) {
      setError("Select at least one project to import.");
      return;
    }
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.importConductor", {
      externalIds: [...selected],
      includeHidden: false,
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "The import failed.");
      return;
    }
    await store.refreshSnapshot();
    const first = res.result?.imported?.[0];
    if (first?.projectId && store.visibleProjects().some((project) => project.id === first.projectId)) {
      store.set({ projectId: first.projectId });
    }
    close();
  };

  /**
   * Re-read Conductor and reconcile projects imported by an older build.
   *
   * Import is idempotent, but it deliberately skipped already-registered
   * projects. Those rows could therefore keep the first importer's placeholder
   * state and empty history forever; this is the explicit repair path.
   */
  const resync = async () => {
    setSyncing(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.syncConductor", {});
    setSyncing(false);
    if (!res.ok) {
      setError(res.error ?? "The re-sync failed.");
      return;
    }
    await store.refreshSnapshot();
    const created = Number(res.result?.workstreams ?? 0);
    const repaired = Number(res.result?.repaired ?? 0);
    const history = Number(res.result?.history ?? 0);
    const messages = Number(res.result?.messages ?? 0);
    const workspaces = created + repaired;
    setNote(
      `Re-synced ${workspaces} workspace${workspaces === 1 ? "" : "s"} — added ${history} history ${
        history === 1 ? "entry" : "entries"
      } and ${messages} chat message${messages === 1 ? "" : "s"}.`,
    );
  };

  if (!open) return null;

  const counts = status?.counts;
  const importable = (status?.candidates ?? []).filter(selectable).length;

  return (
    <div className="overlay" onMouseDown={(event) => event.target === event.currentTarget && !busy && !syncing && close()}>
      <div className="modal wide import-modal" role="dialog" aria-label="Import from Conductor">
        <div className="modal-head">
          <span>Import from Conductor</span>
          <button className="icon-btn" onClick={close} disabled={busy || syncing} aria-label="Close">
            <I.IconX size={14} />
          </button>
        </div>

        <div className="modal-body">
          {loading && <div className="empty-note">Reading the Conductor catalog…</div>}

          {!loading && status && !status.available && (
            <div className="import-empty">
              <I.IconAlert size={17} />
              <div>
                <div>{status.detail}</div>
                <div className="hint">
                  Set <span className="mono">CONDUCTOR_DB_PATH</span> if your Conductor data lives somewhere else.
                </div>
              </div>
            </div>
          )}

          {!loading && status?.available && (
            <>
              <div className="import-summary">
                <div>
                  <div className="import-count">{counts?.projects ?? 0} repositories</div>
                  <div className="hint">
                    {counts?.openProjects ?? 0} with open workspaces · {counts?.alreadyImported ?? 0} already imported
                  </div>
                </div>
                <div className="import-source mono-small" title={status.dbPath ?? ""}>
                  {status.dbPath}
                </div>
              </div>

              <div className="import-toolbar">
                <input
                  value={query}
                  placeholder="Find a repository or organization…"
                  aria-label="Find a Conductor repository"
                  onChange={(event) => setQuery(event.target.value)}
                />
                <button className="btn tiny" onClick={selectActive}>
                  Active only
                </button>
                <button className="btn tiny" onClick={selectAll} disabled={importable === 0}>
                  Select all
                </button>
                <button className="btn tiny" onClick={selectNone}>
                  None
                </button>
              </div>

              <div className="import-list">
                {grouped.length === 0 && <div className="empty-note">No repositories match.</div>}
                {grouped.map(([organization, rows]) => (
                  <section key={organization} className="import-org">
                    <div className="import-org-head">
                      <span>{organization}</span>
                      <span className="count">{rows.length}</span>
                    </div>
                    {rows.map((candidate) => {
                      const disabled = !selectable(candidate);
                      const checked = selected.has(candidate.externalId);
                      return (
                        <label
                          key={candidate.externalId}
                          className="import-row"
                          data-disabled={disabled}
                          data-checked={checked}
                        >
                          <input
                            type="checkbox"
                            checked={checked}
                            disabled={disabled}
                            onChange={() => toggle(candidate.externalId)}
                          />
                          <span className="import-row-body">
                            <span className="import-row-title">
                              {candidate.name}
                              {candidate.hidden && <span className="tag">hidden</span>}
                              {candidate.alreadyImported && <span className="tag">imported</span>}
                            </span>
                            <span className="import-row-sub">{candidateLabel(candidate)}</span>
                            {candidate.reason && <span className="import-row-note">{candidate.reason}</span>}
                          </span>
                          {candidate.lastActiveAt && (
                            <span className="import-row-time">{relativeTime(candidate.lastActiveAt)}</span>
                          )}
                        </label>
                      );
                    })}
                  </section>
                ))}
              </div>

              <div className="hint">
                Each repository becomes a project, and its open Conductor workspaces are imported as workstreams with
                their chat history. Its Conductor checkout seeds the first mirror, so importing does not clone every
                repository from the network. Later, a project can span several repositories.
              </div>
            </>
          )}

          {note && <div className="banner neutral">{note}</div>}
          {error && <div className="banner">{error}</div>}
        </div>

        <div className="modal-foot">
          <button className="btn" onClick={close} disabled={busy || syncing}>
            Cancel
          </button>
          {status?.available && (counts?.alreadyImported ?? 0) > 0 && (
            <button
              className="btn"
              onClick={() => void resync()}
              disabled={busy || loading || syncing}
              title="Re-read Conductor and repair imported workspaces' state, history and chat"
            >
              {syncing ? "Re-syncing…" : `Re-sync ${counts?.alreadyImported ?? 0}`}
            </button>
          )}
          <button
            className="btn"
            onClick={() => void load()}
            disabled={loading || busy || syncing}
            title="Re-read Conductor's catalog"
          >
            Refresh
          </button>
          <button
            className="btn primary"
            onClick={() => void submit()}
            disabled={busy || loading || syncing || !status?.available || selected.size === 0}
          >
            {busy
              ? "Importing…"
              : selected.size > 0
                ? `Import ${selected.size} project${selected.size === 1 ? "" : "s"}`
                : "Import projects"}
          </button>
        </div>
      </div>
    </div>
  );
}
