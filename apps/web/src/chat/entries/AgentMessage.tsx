import { Markdown } from "../../components/Markdown";

export function AgentMessage({ text }: { text: string }) {
  return (
    <div className="msg agent-answer">
      <Markdown text={text} />
    </div>
  );
}
