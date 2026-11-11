import { useEffect, useState } from "react";
import type { DiffPayload } from "../lib/api";
import { fetchDiff, fetchWorkstreamDiff } from "../lib/api";
import { DiffWidget } from "../chat/widgets/DiffWidget";

interface Props {
  runId: string | null;
  /** Fallback for imported workstreams, which have no run yet. */
  workstreamId?: string | null;
  patchKey?: string;
}

export function DiffView({ runId, workstreamId, patchKey }: Props) {
  const [data, setData] = useState<DiffPayload | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!runId && !workstreamId) {
      setData(null);
      return;
    }
    let alive = true;
    setError(null);
    const request = runId ? fetchDiff(runId) : fetchWorkstreamDiff(String(workstreamId));
    request
      .then((payload) => {
        if (alive) setData(payload);
      })
      .catch((err) => {
        if (alive) setError(String(err));
      });
    return () => {
      alive = false;
    };
  }, [runId, workstreamId, patchKey]);

  if (!runId && !workstreamId) return <div className="hint">No run yet.</div>;
  if (error) return <div className="hint">Could not load diff: {error}</div>;
  if (!data) return <div className="hint">Loading diff…</div>;

  return <DiffWidget data={data} />;
}
