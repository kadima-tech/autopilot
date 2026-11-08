import { useEffect, useState } from "react";
import type { DiffPayload } from "../lib/api";
import { fetchDiff, fetchWorkstreamDiff } from "../lib/api";

interface Props {
  runId: string | null;
  /** Fallback for imported workstreams, which have no run yet. */
  workstreamId?: string | null;
  patchKey?: string;
}

type Line = { kind: "add" | "del" | "ctx" | "hunk" | "meta"; text: string; lineNo: number | null };

function parsePatch(patch: string): Array<{ path: string; lines: Line[] }> {
  const files: Array<{ path: string; lines: Line[] }> = [];
  let current: { path: string; lines: Line[] } | null = null;
  let newLine = 0;

  for (const raw of patch.split("\n")) {
    if (raw.startsWith("diff --git ")) {
      const match = /b\/(.+)$/.exec(raw);
      current = { path: match?.[1] ?? raw.replace("diff --git ", ""), lines: [] };
      files.push(current);
      continue;
    }
    if (!current) continue;

    if (raw.startsWith("@@")) {
      const match = /\+(\d+)/.exec(raw);
      newLine = Number(match?.[1] ?? 0);
      current.lines.push({ kind: "hunk", text: raw, lineNo: null });
      continue;
    }

    if (
      raw.startsWith("index ") ||
      raw.startsWith("--- ") ||
      raw.startsWith("+++ ") ||
      raw.startsWith("new file mode") ||
      raw.startsWith("deleted file mode") ||
      raw.startsWith("similarity index") ||
      raw.startsWith("rename ")
    ) {
      continue;
    }

    if (raw.startsWith("+")) {
      current.lines.push({ kind: "add", text: raw.slice(1), lineNo: newLine++ });
    } else if (raw.startsWith("-")) {
      current.lines.push({ kind: "del", text: raw.slice(1), lineNo: null });
    } else {
      current.lines.push({ kind: "ctx", text: raw.startsWith(" ") ? raw.slice(1) : raw, lineNo: newLine++ });
    }
  }

  return files.filter((f) => f.lines.some((l) => l.kind === "add" || l.kind === "del"));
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

  if (!data.patch) {
    return (
      <div className="hint">
        No changes on this branch yet.
        {data.note ? ` (${data.note})` : ""}
      </div>
    );
  }

  const files = parsePatch(data.patch);

  return (
    <div>
      <div className="diff-summary">
        <strong style={{ color: "var(--text)" }}>{data.files} files</strong>
        <span style={{ color: "var(--green)" }}>+{data.additions}</span>
        <span style={{ color: "var(--red)" }}>−{data.deletions}</span>
        <span style={{ flex: 1 }} />
        <span className="mono">
          {data.base?.slice(0, 7)} → {data.head}
        </span>
      </div>

      {data.commits?.length > 0 && (
        <div style={{ marginBottom: 12, display: "flex", flexDirection: "column", gap: 4 }}>
          {data.commits.map((c) => (
            <span key={c.sha} className="commit-line">
              <span>●</span>
              <span style={{ color: "var(--faint)" }}>{c.sha.slice(0, 7)}</span>
              {c.subject}
            </span>
          ))}
        </div>
      )}

      <div className="diff">
        {files.map((file) => (
          <div key={file.path}>
            <div className="diff-file">
              <span style={{ color: "var(--violet)" }}>◆</span>
              {file.path}
            </div>
            {file.lines.map((line, i) => (
              <div key={i} className={`diff-line ${line.kind === "add" ? "add" : line.kind === "del" ? "del" : line.kind === "hunk" ? "hunk" : ""}`}>
                <span className="ln">{line.lineNo ?? ""}</span>
                <span className="code">{line.kind === "hunk" ? line.text : `${line.kind === "add" ? "+" : line.kind === "del" ? "-" : " "}${line.text}`}</span>
              </div>
            ))}
          </div>
        ))}
      </div>
    </div>
  );
}
