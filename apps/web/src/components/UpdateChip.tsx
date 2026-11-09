import { useEffect, useState } from "react";
import { fetchSettings, fetchUpdates, postCommand, type UpdateStatus } from "../lib/api";
import * as I from "./icons";

function shortSha(sha: string): string {
  return sha ? sha.slice(0, 8) : "unknown";
}

export function UpdateChip() {
  const [update, setUpdate] = useState<UpdateStatus | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [savingSettings, setSavingSettings] = useState(false);
  const [autoUpdate, setAutoUpdate] = useState(true);
  const [applied, setApplied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;

    const loadSettings = async () => {
      const settings = await fetchSettings();
      if (!cancelled) setAutoUpdate(settings.autoUpdate);
    };

    const poll = async () => {
      const next = await fetchUpdates();
      if (cancelled) return;
      setUpdate(next);
      if (typeof next.autoUpdate === "boolean") setAutoUpdate(next.autoUpdate);
      if (next.applied) setApplied(true);
    };

    void loadSettings();
    void poll();
    const timer = setInterval(() => void poll(), 60_000);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, []);

  if (!update?.behind) return null;

  const apply = async () => {
    setBusy(true);
    setError(null);
    const response = await postCommand("app.update", {});
    setBusy(false);
    if (!response.ok) {
      setError(response.error ?? "The update could not be applied");
      return;
    }
    setApplied(true);
  };

  const toggleAutoUpdate = async () => {
    const next = !autoUpdate;
    setSavingSettings(true);
    setError(null);
    const response = await postCommand("app.settings.update", { autoUpdate: next });
    setSavingSettings(false);
    if (!response.ok) {
      setError(response.error ?? "The preference could not be saved");
      return;
    }
    const saved = response.result?.settings?.autoUpdate;
    setAutoUpdate(typeof saved === "boolean" ? saved : next);
  };

  const count = update.commits.length;
  const activeRuns = update.activeRuns ?? 0;
  const updateError = error ?? update.autoUpdateError ?? null;

  return (
    <div className="update">
      <button
        className="update-chip"
        onClick={() => setOpen((value) => !value)}
        title={`${count} commit${count === 1 ? "" : "s"} behind`}
        aria-label={`Update available: ${count} commit${count === 1 ? "" : "s"} behind`}
        aria-expanded={open}
      >
        <I.IconRefresh size={13} />
      </button>

      {open ? (
        <div className="update-panel" role="dialog" aria-label="Update available">
          <div className="update-panel-head">Update available</div>
          <div className="update-shas">
            <span>
              current <code>{shortSha(update.currentSha)}</code>
            </span>
            <span>
              remote <code>{shortSha(update.remoteSha)}</code>
            </span>
          </div>

          <div className="update-setting">
            <label className="update-toggle">
              <input
                type="checkbox"
                checked={autoUpdate}
                disabled={savingSettings}
                onChange={() => void toggleAutoUpdate()}
              />
              <span>Update automatically when idle</span>
            </label>
            <span className="update-setting-value">{autoUpdate ? "On" : "Off"}</span>
          </div>

          <ul className="update-commits">
            {update.commits.map((commit) => (
              <li key={commit.sha} title={`${commit.sha} · ${commit.date}`}>
                {commit.subject}
              </li>
            ))}
          </ul>

          {update.waitingForRun ? (
            <div className="update-waiting">
              Waiting for {activeRuns} active run{activeRuns === 1 ? "" : "s"} to finish. The update
              will apply automatically on a later check once no run is queued, leased or running.
            </div>
          ) : null}

          {updateError ? <div className="update-error">{updateError}</div> : null}
          {applied ? <div className="update-notice">Update applied. Restarting…</div> : null}
          <button className="btn primary update-action" onClick={apply} disabled={busy || applied}>
            {busy ? "Updating…" : applied ? "Restarting…" : "Update & restart"}
          </button>
        </div>
      ) : null}
    </div>
  );
}
