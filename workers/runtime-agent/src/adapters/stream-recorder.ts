/**
 * Test support for harness stream parsers: collects what a parser emits and
 * gives it a clock the test moves, so durations are exact.
 */
export function streamRecorder() {
  const events: Array<{ type: string; payload: Record<string, unknown> }> = [];
  let clock = 0;
  return {
    events,
    ctx: {
      emit: (type: string, payload: Record<string, unknown>) => void events.push({ type, payload }),
      resumeSessionId: null,
      worktree: "/repo",
    },
    now: () => clock,
    advance(ms: number) {
      clock += ms;
    },
    toolCalls: () => events.filter((event) => event.type === "tool.call").map((event) => event.payload),
  };
}

/** Recorded harness output, one JSON event per line, as the parser receives it. */
export function feed(stream: { onLine(line: string): void }, ...events: unknown[]): void {
  for (const event of events) stream.onLine(JSON.stringify(event));
}
