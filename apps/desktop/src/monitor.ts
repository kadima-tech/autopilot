import {
  collectAttentions,
  diffAttention,
  type AttentionChange,
  type AttentionRecord,
  type SnapshotLike,
} from "./attention";

export interface AttentionMonitorOptions {
  baseUrl: string;
  intervalMs?: number;
  onState: (change: AttentionChange) => void;
  onError?: (error: Error) => void;
  fetchImpl?: typeof fetch;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Polls the control plane's snapshot rather than listening to the renderer.
 *
 * The whole point of desktop notifications is that they still work while the
 * window is hidden, or before it has finished loading. Polling `/api/snapshot`
 * keeps the main process independent of React, SSE reconnect timing, and
 * background-tab throttling. The payload is local and small; a few seconds of
 * latency is the right trade for not missing an approval.
 */
export class AttentionMonitor {
  private readonly options: AttentionMonitorOptions;
  private timer: NodeJS.Timeout | null = null;
  private previous: AttentionRecord[] | null = null;
  private busy = false;
  private stopped = false;
  private lastError: string | null = null;

  constructor(options: AttentionMonitorOptions) {
    this.options = options;
  }

  get baseUrl(): string {
    return this.options.baseUrl.replace(/\/+$/, "");
  }

  start(): void {
    if (this.timer) return;
    this.stopped = false;
    void this.poll();
    this.timer = setInterval(() => void this.poll(), this.options.intervalMs ?? 4000);
    this.timer.unref?.();
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  async poll(): Promise<void> {
    if (this.busy || this.stopped) return;
    this.busy = true;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 5000);
    try {
      const fetchImpl = this.options.fetchImpl ?? fetch;
      const response = await fetchImpl(`${this.baseUrl}/api/snapshot`, { signal: controller.signal });
      if (!response.ok) throw new Error(`snapshot request failed with HTTP ${response.status}`);
      const body = (await response.json()) as SnapshotLike & { workstreams?: unknown };
      if (!Array.isArray(body.workstreams)) throw new Error("snapshot did not contain a workstreams array");

      const current = collectAttentions(body);
      const change = diffAttention(this.previous, current);
      this.previous = current;
      this.lastError = null;
      if (!this.stopped) this.options.onState(change);
    } catch (error) {
      const message = errorMessage(error);
      // Keep the previous set on a network blip. Treating an unreachable server
      // as "everything is resolved" would clear the badge and then re-notify
      // the same items when it came back.
      if (message !== this.lastError) {
        this.lastError = message;
        this.options.onError?.(error instanceof Error ? error : new Error(message));
      }
    } finally {
      clearTimeout(timer);
      this.busy = false;
    }
  }
}
