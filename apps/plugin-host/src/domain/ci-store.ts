import { isFinal, type CiRun, type CiRunDetail } from "./providers";

/**
 * What the control plane already holds of CI, so a read asks the provider
 * only for what it lacks. Lookups are by key (a commit, a run), never by
 * scanning a window, so nothing is missed because it fell off a page: a key
 * that is not held, or is held but may still change, goes to the provider.
 *
 * A finished answer does not change, so it is kept; one that may still move
 * (a running run, a commit whose CI has not started) is reused only for
 * `LIVE_MS`, long enough to absorb several clients asking at once.
 */

/** How long an answer that may still change is reused before the provider is asked again. */
export const LIVE_MS = 15_000;
/** Entries kept per kind; the oldest is dropped past this. */
export const STORE_ENTRIES = 500;

interface Entry<T> {
  at: number;
  value: T;
  final: boolean;
}

class Held<T> {
  private readonly entries = new Map<string, Entry<T>>();

  get(key: string, now: number): T | null {
    const entry = this.entries.get(key);
    if (!entry) return null;
    if (!entry.final && now - entry.at >= LIVE_MS) return null;
    // Re-insert so the map's order is least recently used first.
    this.entries.delete(key);
    this.entries.set(key, entry);
    return entry.value;
  }

  put(key: string, value: T, final: boolean, now: number): void {
    this.entries.delete(key);
    this.entries.set(key, { at: now, value, final });
    while (this.entries.size > STORE_ENTRIES) this.entries.delete(this.entries.keys().next().value!);
  }

  /** Drop an entry held as finished; one that may still change ages out on its own. */
  reopen(key: string): void {
    if (this.entries.get(key)?.final) this.entries.delete(key);
  }

  clear(): void {
    this.entries.clear();
  }
}

/** Where a key lives: the same commit or run id means different things on another provider or target. */
export interface CiPlace {
  provider: string;
  target: string;
}

const key = (place: CiPlace, id: string) => `${place.provider}\u0000${place.target}\u0000${id}`;

export class CiStore {
  private readonly commits = new Held<CiRun[]>();
  private readonly details = new Held<CiRunDetail>();
  private readonly heads = new Held<string>();

  constructor(private readonly now: () => number = Date.now) {}

  /**
   * The head commit of change request `number`: held for `LIVE_MS` (a push
   * moves it), else read through `fetch`. An unknown head ("") is not held.
   */
  async changeHead(place: CiPlace, number: number, fetch: () => Promise<string>): Promise<string> {
    const id = key(place, `change:${number}`);
    const held = this.heads.get(id, this.now());
    if (held) return held;
    const head = await fetch();
    if (head) this.heads.put(id, head, false, this.now());
    return head;
  }

  /**
   * Every run of `sha`: held, or read through `fetch` and held. A commit with
   * no runs yet is not final: its CI may simply not have started.
   */
  async commitRuns(place: CiPlace, sha: string, fetch: () => Promise<CiRun[]>): Promise<CiRun[]> {
    const id = key(place, sha);
    const held = this.commits.get(id, this.now());
    if (held) return held;
    const runs = await fetch();
    this.commits.put(id, runs, runs.length > 0 && runs.every((run) => isFinal(run.status)), this.now());
    return runs;
  }

  /** One run's detail: held when it finished, else read through `fetch`. */
  async run(place: CiPlace, runId: string, fetch: () => Promise<CiRunDetail>): Promise<CiRunDetail> {
    const id = key(place, runId);
    const held = this.details.get(id, this.now());
    if (held) return held;
    const detail = await fetch();
    this.details.put(id, detail, isFinal(detail.run.status), this.now());
    return detail;
  }

  /**
   * Runs a provider just reported live. One that is running again (a re-run
   * keeps its id) drops what was held of it and its commit, so a finished
   * answer is never served for work that started over.
   */
  observe(place: CiPlace, runs: CiRun[]): void {
    for (const run of runs) {
      if (isFinal(run.status)) continue;
      this.details.reopen(key(place, run.id));
      this.commits.reopen(key(place, run.sha));
    }
  }

  clear(): void {
    this.commits.clear();
    this.details.clear();
    this.heads.clear();
  }
}
