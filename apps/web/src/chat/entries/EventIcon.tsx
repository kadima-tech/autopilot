import * as I from "../../components/icons";

export function EventIcon({ type }: { type: string }) {
  if (type === "agent.thinking") return <I.IconSparkles size={14} />;
  if (type === "agent.image") return <I.IconImage size={14} />;
  if (type.startsWith("git.")) return <I.IconCommit size={14} />;
  if (type.startsWith("test.")) return <I.IconCheck size={14} />;
  if (type.startsWith("tool.")) return <I.IconTerminal size={14} />;
  if (type.startsWith("file.")) return <I.IconFile size={14} />;
  if (type.startsWith("approval") || type.startsWith("attention")) return <I.IconShield size={14} />;
  if (type === "run.completed") return <I.IconCheck size={14} />;
  if (type === "run.failed" || type === "run.stalled") return <I.IconAlert size={14} />;
  if (type === "run.progress") return <I.IconClock size={14} />;
  if (type === "workstream.integrated" || type.startsWith("change.")) return <I.IconBranch size={14} />;
  if (type === "workstream.imported") return <I.IconLayers size={14} />;
  return <I.IconChat size={14} />;
}
