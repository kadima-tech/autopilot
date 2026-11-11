import { SystemNote } from "../entries/SystemNote";
import { RunCompleted } from "./RunCompleted";

export interface RunStatusData {
  status: "completed" | "failed" | "stalled" | "cancelled";
  hasAnswer?: boolean;
  payload: Record<string, any>;
}

export function RunStatus({ data }: { data: RunStatusData }) {
  const p = data.payload;
  switch (data.status) {
    case "completed":
      return <RunCompleted data={{ payload: p, hasAnswer: data.hasAnswer ?? false }} />;
    case "failed":
      return (
        <div>
          <div className="msg" style={{ color: "var(--red)" }}>
            {p.error}
          </div>
        </div>
      );
    case "stalled":
      return (
        <div>
          <div className="msg" style={{ color: "var(--amber)" }}>
            Stalled: {p.reason}
          </div>
        </div>
      );
    case "cancelled":
      return (
        <SystemNote>
          <span>Cancelled {p.reason ? `· ${p.reason}` : ""}</span>
        </SystemNote>
      );
  }
}
