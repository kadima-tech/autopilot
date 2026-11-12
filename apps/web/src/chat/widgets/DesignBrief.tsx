import { Markdown } from "../../components/Markdown";

export interface DesignBriefData {
  body: string;
  /** A brief collapses behind its first line; a later message shows in full. */
  kind?: "brief" | "message";
}

export function DesignBrief({ data }: { data: DesignBriefData }) {
  const kind = data.kind ?? "brief";
  const lead = data.body.split("\n").find(line => line.trim())?.replace(/^#+\s*/, "") ?? "Your brief";
  return <div className="planning-user-message design-user-message">
    <span className="design-message-meta">You{kind === "brief" ? " · Brief" : ""}</span>
    {kind === "brief" ? <>
      <p>{lead}</p>
      <details><summary>Read the full brief</summary><Markdown text={data.body} /></details>
    </> : <p>{data.body}</p>}
  </div>;
}
