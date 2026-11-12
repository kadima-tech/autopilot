import * as I from "../../components/icons";

export function GitCommit({ data }: { data: Record<string, any> }) {
  return (
    <div>
      <span className="commit-line">
        <I.IconCommit size={13} />
        <span style={{ color: "var(--faint)" }}>{data.sha.slice(0, 7)}</span>
        {data.subject}
      </span>
    </div>
  );
}
