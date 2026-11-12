export function ToolCall({ data }: { data: Record<string, any> }) {
  return (
    <div>
      <div className="tool-line">
        <span style={{ color: data.ok ? "var(--green)" : "var(--red)" }}>{data.ok ? "✓" : "✕"}</span>
        <span>{data.name}</span>
        {data.output ? <span style={{ color: "var(--faint)" }}>{String(data.output).split("\n").length} lines</span> : null}
      </div>
    </div>
  );
}
