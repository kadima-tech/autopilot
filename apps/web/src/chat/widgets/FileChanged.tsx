import { SystemNote } from "../entries/SystemNote";

export function FileChanged({ data }: { data: Record<string, any> }) {
  return (
    <SystemNote>
      <span className="mono">{data.path}</span>
      <span style={{ color: "var(--green)" }}>+{data.additions}</span>
      <span style={{ color: "var(--red)" }}>−{data.deletions}</span>
    </SystemNote>
  );
}
