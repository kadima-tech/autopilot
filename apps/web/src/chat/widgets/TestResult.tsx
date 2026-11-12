export function TestResult({ data }: { data: Record<string, any> }) {
  return (
    <div>
      <div className={`test-line ${data.status}`}>{data.name}</div>
    </div>
  );
}
