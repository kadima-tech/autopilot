export function RunProgress({ data }: { data: Record<string, any> }) {
  return (
    <div className="progress-line">
      <span>{data.message}</span>
      {typeof data.step === "number" && typeof data.total === "number" && (
        <>
          <span className="progress-bar">
            <span style={{ width: `${Math.min(100, (data.step / data.total) * 100)}%` }} />
          </span>
          <span className="mono">
            {data.step}/{data.total}
          </span>
        </>
      )}
    </div>
  );
}
