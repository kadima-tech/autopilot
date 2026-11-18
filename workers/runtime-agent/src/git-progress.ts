import { repositoryNameFromRemote } from "@autopilot/contracts";

/**
 * Git's own transfer progress (`git fetch --progress`), reworded for the person
 * watching a run: a first fetch of a large repository takes minutes, and
 * without this the run shows one unchanging line.
 */
export type GitProgressPhase = "preparing" | "downloading" | "unpacking";

export interface GitProgress {
  phase: GitProgressPhase;
  percent: number;
  /** As git reports it, in a person's units: `1.2 GB`. */
  received?: string;
  rate?: string;
}

const PHASES: Record<string, GitProgressPhase> = {
  Counting: "preparing",
  Compressing: "preparing",
  Receiving: "downloading",
  Unpacking: "unpacking",
  Resolving: "unpacking",
};

const UNITS: Record<string, string> = { bytes: "bytes", KiB: "KB", MiB: "MB", GiB: "GB" };

const SIZE = String.raw`([\d.]+) (bytes|KiB|MiB|GiB)`;
const PROGRESS_LINE = new RegExp(
  String.raw`^(?:remote: )?(Counting|Compressing|Receiving|Unpacking|Resolving) (?:objects|deltas):\s+(\d+)% \(\d+/\d+\)(?:, ${SIZE}(?: \| ${SIZE}/s)?)?`,
);

function size(value: string, unit: string): string {
  return `${Number(Number(value).toFixed(1))} ${UNITS[unit]}`;
}

/** One line of git's progress output; null for anything else git writes to stderr. */
export function parseGitProgress(line: string): GitProgress | null {
  const match = PROGRESS_LINE.exec(line.trim());
  if (!match) return null;
  const [, step, percent, received, receivedUnit, rate, rateUnit] = match;
  return {
    phase: PHASES[step!]!,
    percent: Number(percent),
    ...(received && receivedUnit ? { received: size(received, receivedUnit) } : {}),
    ...(rate && rateUnit ? { rate: `${size(rate, rateUnit)}/s` } : {}),
  };
}

/** `what` is the download in words, as `remoteLabel` gives it: "app from GitHub". */
export function gitProgressMessage(progress: GitProgress, what: string): string {
  const percent = `${progress.percent}%`;
  if (progress.phase === "preparing") return `Preparing to download ${what} · ${percent}`;
  if (progress.phase === "unpacking") return `Unpacking · ${percent}`;
  return [
    `Downloading ${what}`,
    percent,
    ...(progress.received ? [`${progress.received} received`] : []),
    ...(progress.rate ? [progress.rate] : []),
  ].join(" · ");
}

export const GIT_PROGRESS_INTERVAL_MS = 5_000;

/**
 * Feed it git's stderr as it arrives; it calls `emit` with a message when the
 * phase changes and otherwise at most once per `intervalMs`.
 */
export function gitProgressReporter(
  what: string,
  emit: (message: string) => void,
  now: () => number = Date.now,
  intervalMs = GIT_PROGRESS_INTERVAL_MS,
): (chunk: string) => void {
  let rest = "";
  let phase: GitProgressPhase | null = null;
  let emittedAt = 0;
  return (chunk) => {
    // Git redraws a progress line with a carriage return, so both end an update.
    const lines = (rest + chunk).split(/[\r\n]/);
    rest = (lines.pop() ?? "").slice(-4096);
    for (const line of lines) {
      const progress = parseGitProgress(line);
      if (!progress) continue;
      const at = now();
      if (progress.phase === phase && at - emittedAt < intervalMs) continue;
      phase = progress.phase;
      emittedAt = at;
      emit(gitProgressMessage(progress, what));
    }
  };
}

function remoteHost(url: string): string | null {
  const scp = /^(?:[^@/]+@)?([^:/]+):(?!\/)/.exec(url);
  if (scp) return scp[1]!;
  try {
    return new URL(url).hostname || null;
  } catch {
    return null;
  }
}

/**
 * A remote in words: "app from GitHub", "app from git.example.com", or just
 * "app" for a path. Built from the host and the last path segment only, so a
 * credential embedded in the URL never reaches a message.
 */
export function remoteLabel(url: string): string {
  const name = repositoryNameFromRemote(url) ?? "the repository";
  const host = remoteHost(url.trim());
  if (!host) return name;
  return `${name} from ${host.toLowerCase() === "github.com" ? "GitHub" : host}`;
}
