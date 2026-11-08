import type { ChangeRequestStatus } from "@autopilot/contracts";
import { changeRequestNumber } from "@autopilot/contracts";
import type { Db } from "../db";
import { parseRepoSlug, providerForRemote } from "./providers";
import type { EventStore, StreamMessage } from "./store";
import { loadWorkstreamView, parseStoredChange } from "./views";

type Row = Record<string, any>;

/** How often the control plane refreshes linked change requests by default. */
const DEFAULT_SYNC_MS = 30_000;

export interface ChangeReadResult {
  ok: boolean;
  change?: ChangeRequestStatus;
  error?: string;
  /** HTTP status the route should use when the read failed. */
  code?: number;
}

/**
 * Whether two provider readings describe the same state.
 *
 * The URL is part of the comparison because a provider can canonicalise it
 * after opening. Head/base SHAs matter too: a force-push or rebase changes what
 * the review points at even when `mergeable` still looks green.
 */
export function sameChangeRequest(
  left: ChangeRequestStatus | null | undefined,
  right: ChangeRequestStatus | null | undefined,
): boolean {
  if (!left || !right) return left === right;
  return (
    left.provider === right.provider &&
    left.number === right.number &&
    left.url === right.url &&
    left.state === right.state &&
    left.merged === right.merged &&
    Boolean(left.draft) === Boolean(right.draft) &&
    left.mergeable === right.mergeable &&
    left.mergeableState === right.mergeableState &&
    left.headBranch === right.headBranch &&
    left.headSha === right.headSha &&
    left.baseSha === right.baseSha &&
    left.mergeCommitSha === right.mergeCommitSha
  );
}

/**
 * Keeps local workstream views in step with the forge.
 *
 * A completed run only proves the branch exists; the forge decides whether it
 * can merge. This poller reads the linked PR/MR, caches the answer on the
 * workstream and broadcasts the refreshed view, so a review blocker appears in
 * the sidebar without waiting for the user to reselect the workstream.
 */
export class ChangeRequestSync {
  private timer: NodeJS.Timeout | null = null;
  private running = false;
  private stopped = true;
  private readonly reportedErrors = new Map<string, string>();

  constructor(
    private db: Db,
    private store: EventStore,
    private options: {
      intervalMs?: number;
      /** Called after a provider reports the change request merged. */
      onMerged?: (workstreamId: string, change: ChangeRequestStatus) => Promise<unknown>;
    } = {},
  ) {}

  private intervalMs(): number {
    if (this.options.intervalMs !== undefined) return this.options.intervalMs;
    const configured = Number(process.env.AUTOPILOT_CHANGE_SYNC_MS);
    if (Number.isFinite(configured) && configured >= 0) return configured;
    return DEFAULT_SYNC_MS;
  }

  start(): void {
    if (!this.stopped) return;
    if (this.intervalMs() <= 0) return;
    this.stopped = false;
    this.schedule(0);
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
  }

  private schedule(delayMs: number): void {
    if (this.stopped) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.tick();
    }, delayMs);
    this.timer.unref?.();
  }

  private async tick(): Promise<void> {
    if (this.running) return;
    this.running = true;
    try {
      await this.syncAll();
    } catch (err) {
      console.warn(`[api] change-request poll failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      this.running = false;
      if (!this.stopped) this.schedule(this.intervalMs());
    }
  }

  /** Read every linked, unfinished change request once. */
  async syncAll(): Promise<void> {
    const rows = await this.db.rows<Row>(
      `select id from workstreams
        where (pr_url is not null or pr_number is not null)
          and archived = false
          and status <> 'done'
        order by updated_at desc`,
    );
    for (const row of rows) {
      let result: ChangeReadResult;
      try {
        result = await this.read(row.id);
      } catch (err) {
        this.reportError(row.id, err instanceof Error ? err.message : String(err));
        continue;
      }
      if (!result.ok) {
        this.reportError(row.id, result.error ?? "unknown error");
        continue;
      }
      const change = result.change;
      const onMerged = this.options.onMerged;
      if (change?.merged && onMerged) {
        try {
          await onMerged(row.id, change);
          this.reportedErrors.delete(row.id);
        } catch (err) {
          this.reportError(row.id, err instanceof Error ? err.message : String(err));
        }
      } else {
        this.reportedErrors.delete(row.id);
      }
    }
  }

  /** Read one linked change request and cache it for every view. */
  async read(workstreamId: string): Promise<ChangeReadResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, code: 404, error: "not found" };
    if (!ws.pr_url && ws.pr_number == null) {
      return { ok: false, code: 404, error: "no change request linked" };
    }

    const repo = ws.repo_id ? await this.db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]) : null;
    if (!repo) return { ok: false, code: 404, error: "unknown repository" };

    const number = changeRequestNumber(ws.pr_number, ws.pr_url);
    if (!number) {
      return { ok: false, code: 400, error: "The change request number is missing; re-open the change request." };
    }

    const provider = await providerForRemote(repo.remote_url ?? null, ws.pr_provider ?? repo.provider ?? null);
    let status: Awaited<ReturnType<typeof provider.detect>>;
    try {
      status = await provider.detect();
    } catch (err) {
      return { ok: false, code: 502, error: err instanceof Error ? err.message : String(err) };
    }
    if (!status.available) {
      return { ok: false, code: 400, error: `${provider.label} is unavailable: ${status.detail}` };
    }
    if (!status.capabilities.changeRequests) {
      return { ok: false, code: 400, error: `${provider.label} does not support change requests` };
    }

    try {
      const change = await provider.getChangeRequest(
        { slug: parseRepoSlug(repo.remote_url ?? null) ?? repo.name, remoteUrl: repo.remote_url ?? null },
        number,
      );
      await this.persist(ws, change);
      return { ok: true, change };
    } catch (err) {
      return { ok: false, code: 502, error: err instanceof Error ? err.message : String(err) };
    }
  }

  private async persist(ws: Row, change: ChangeRequestStatus): Promise<void> {
    if (sameChangeRequest(parseStoredChange(ws.pr_status), change)) return;

    const number = Number(change.number);
    await this.db.rows(
      `update workstreams
          set pr_status = $2::jsonb,
              pr_url = coalesce(nullif($3, ''), pr_url),
              pr_number = coalesce($4, pr_number),
              pr_provider = coalesce(nullif($5, ''), pr_provider)
        where id = $1`,
      [
        ws.id,
        JSON.stringify(change),
        String(change.url ?? ""),
        Number.isFinite(number) && number > 0 ? number : null,
        String(change.provider ?? ""),
      ],
    );

    const view = await loadWorkstreamView(this.db, ws.id);
    if (view) {
      this.store.bus.emit("message", { kind: "workstream", workstream: view } satisfies StreamMessage);
    }
  }

  private reportError(workstreamId: string, error: string): void {
    if (this.reportedErrors.get(workstreamId) === error) return;
    this.reportedErrors.set(workstreamId, error);
    console.warn(`[api] could not sync change request for ${workstreamId}: ${error}`);
  }
}
