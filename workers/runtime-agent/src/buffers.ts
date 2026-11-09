/**
 * Bounded buffers for harness process output.
 *
 * Harnesses are external programs. A watch mode, a progress bar or a verbose
 * logger can produce output far faster than a person can read, and a harness
 * that never prints a newline can otherwise grow one string until the worker
 * runs out of memory. The turn only needs the tail of stderr for an error
 * message and newline-delimited stdout for events, so both are capped.
 */
export const MAX_STDERR_CHARS = 64 * 1024;
export const MAX_STDOUT_LINE_CHARS = 4 * 1024 * 1024;

const TRUNCATED_PREFIX = "… [earlier output truncated] …\n";

/** Keep the newest part of a stderr stream, with a marker when it was cut. */
export function appendTail(
  current: string,
  chunk: string,
  max = MAX_STDERR_CHARS,
): string {
  const next = current + chunk;
  if (next.length <= max) return next;
  const body = Math.max(0, max - TRUNCATED_PREFIX.length);
  return `${TRUNCATED_PREFIX}${next.slice(-body)}`;
}

/**
 * Split a stdout chunk into lines and return the unterminated remainder.
 *
 * A pathologically long line is emitted once, truncated, instead of being held
 * forever. That keeps a broken harness from turning into an unbounded string;
 * the adapter's JSON parser will simply reject the truncated line.
 */
export function appendLineChunk(
  buffer: string,
  chunk: string,
  onLine: (line: string) => void,
  max = MAX_STDOUT_LINE_CHARS,
): string {
  const next = buffer + chunk;
  const lines = next.split("\n");
  let rest = lines.pop() ?? "";
  for (const line of lines) {
    if (line.trim()) onLine(line);
  }
  if (rest.length > max) {
    onLine(`${rest.slice(0, max)}\n… [output line truncated]`);
    rest = "";
  }
  return rest;
}
