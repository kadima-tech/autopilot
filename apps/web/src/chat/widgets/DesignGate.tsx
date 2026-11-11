export interface DesignGateData {
  /** "gate", "handoff" or "error"; it picks the note's style and an error is announced as an alert. */
  kind: string;
  body: string;
}

export function DesignGate({ data }: { data: DesignGateData }) {
  return <div className={`design-system-note design-system-note-${data.kind}`} role={data.kind === "error" ? "alert" : "status"}>
    <span>{data.body}</span>
  </div>;
}
