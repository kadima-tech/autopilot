import { useEffect, useState } from "react";
import { fetchUpdates, postCommand, type UpdateStatus } from "../lib/api";

function shortSha(sha: string): string {
  return sha ? sha.slice(0, 8) : "unknown";
}

export function UpdateChip() {
  const [update, setUpdate] = useState<UpdateStatus | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [applied, setApplied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;

    const poll = async () => {
      const next = await fetchUpdates();
      if (!cancelled) setUpdate(next);
    };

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

  const count = update.commits.length;

  return (
    <div className="update">
      <button className="update-chip" onClick={() => setOpen((value) => !value)}>
        {count} commit{count === 1 ? "" : "s"} behind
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
          <ul className="update-commits">
            {update.commits.map((commit) => (
              <li key={commit.sha} title={`${commit.sha} · ${commit.date}`}>
                {commit.subject}
              </li>
            ))}
          </ul>
          {error ? <div className="update-error">{error}</div> : null}
          {applied ? <div className="update-notice">Update applied. Restarting…</div> : null}
          <button className="btn primary update-action" onClick={apply} disabled={busy || applied}>
            {busy ? "Updating…" : applied ? "Restarting…" : "Update & restart"}
          </button>
        </div>
      ) : null}
    </div>
  );
}
