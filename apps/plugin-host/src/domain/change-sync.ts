import type { ChangeRequestStatus } from "@autopilot/contracts";
import { changeRequestNumber } from "@autopilot/contracts";
import type { Db } from "../db";
import { parseRepoSlug, providerForRemote, type RepoProvider, type RepoRef } from "./providers";
import { recordRepositoryReading } from "./repository-freshness";
import type { EventStore } from "./store";
import { parseStoredChange } from "./views";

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

type LinkedChangeRequest =
  | { ok: true; provider: RepoProvider; repo: RepoRef; number: number }
  | { ok: false; code: number; error: string };

/** The forge, repository and number of a workstream's linked change request, once the forge can answer for it. */
async function linkedChangeRequest(db: Db, ws: Row): Promise<LinkedChangeRequest> {
  if (!ws.pr_url && ws.pr_number == null) {
    return { ok: false, code: 404, error: "no change request linked" };
  }

  const repo = ws.repo_id ? await db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]) : null;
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
  const remoteUrl = repo.remote_url ?? null;
  return { ok: true, provider, repo: { slug: parseRepoSlug(remoteUrl) ?? repo.name, remoteUrl }, number };
}

/** A reading of a change request that nobody can still merge: merged, or closed on the forge. */
function changeRequestSettled(change: Pick<ChangeRequestStatus, "merged" | "state">): boolean {
  return change.merged || change.state === "closed" || change.state === "merged" || change.state === "locked";
}

/**
 * Close the change request of a workstream that was archived or continued in
 * another one, so superseded work does not stay open for review on the forge.
 *
 * A merged or already-closed change request is left alone; the stored reading
 * is checked first so archiving one whose work merged costs no forge call.
 * The live reading decides, then the forge's reading after the close is cached
 * on the workstream. Returns null when there was nothing to close.
 */
export async function closeSupersededChangeRequest(
  db: Db,
  store: EventStore,
  ws: Row,
  comment: string,
  actorId: string,
): Promise<ChangeRequestStatus | null> {
  const stored = parseStoredChange(ws.pr_status);
  if (stored && changeRequestSettled(stored)) return null;
  const linked = await linkedChangeRequest(db, ws);
  if (!linked.ok) {
    if (linked.code === 404) return null;
    throw new Error(linked.error);
  }
  const { provider, repo, number } = linked;
  if (!provider.closeChangeRequest) return null;
  const live = await provider.getChangeRequest(repo, number);
  if (changeRequestSettled(live)) {
    if (!sameChangeRequest(stored, live)) {
      await store.append(String(ws.id), [{ type: "change.observed", payload: { status: { ...live } } }], actorId);
    }
    return null;
  }
  const closed = await provider.closeChangeRequest({ repo, number, comment });
  await store.append(String(ws.id), [{ type: "change.observed", payload: { status: { ...closed } } }], actorId);
  return closed;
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

  /**
   * Read one linked change request and cache it for every view. Every
   * attempt is recorded (`repository_readings`), so a read that keeps failing
   * shows as unconfirmed state instead of passing for current.
   */
  async read(workstreamId: string): Promise<ChangeReadResult> {
    const ws = await this.db.one<Row>(`select * from workstreams where id = $1`, [workstreamId]);
    if (!ws) return { ok: false, code: 404, error: "not found" };
    const result = await this.readLinked(ws);
    // Nothing linked is not a failed read: there is nothing to be fresh about.
    if (result.ok || result.code !== 404) {
      await recordRepositoryReading(this.db, String(ws.id), "change_request", result.ok ? null : (result.error ?? "unknown error"));
    }
    return result;
  }

  private async readLinked(ws: Row): Promise<ChangeReadResult> {
    const linked = await linkedChangeRequest(this.db, ws);
    if (!linked.ok) return linked;
    try {
      const change = await linked.provider.getChangeRequest(linked.repo, linked.number);
      await this.persist(ws, change);
      return { ok: true, change };
    } catch (err) {
      return { ok: false, code: 502, error: err instanceof Error ? err.message : String(err) };
    }
  }

  private async persist(ws: Row, change: ChangeRequestStatus): Promise<void> {
    if (sameChangeRequest(parseStoredChange(ws.pr_status), change)) return;

    await this.store.append(String(ws.id), [{ type: "change.observed", payload: { status: { ...change } } }], "system");
  }

  private reportError(workstreamId: string, error: string): void {
    if (this.reportedErrors.get(workstreamId) === error) return;
    this.reportedErrors.set(workstreamId, error);
    console.warn(`[api] could not sync change request for ${workstreamId}: ${error}`);
  }
}
