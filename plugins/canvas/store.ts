import type { PluginStorage } from "@autopilot/plugin-api";
import {
  agentAppliesDirectly,
  applyOps,
  CanvasError,
  CanvasOps,
  describeOps,
  HISTORY_LIMIT,
  readCanvas,
  versionOf,
  type Author,
  type CanvasDoc,
  type CanvasOp,
  type CanvasVersion,
} from "./canvas";

const DOCS = "canvas";
const HISTORY = "history";
const LINKS = "links";

/** What a version list entry carries; the frames are read one version at a time. */
export interface VersionSummary {
  revision: number;
  title: string;
  author: Author;
  at: string;
}

/** The canvas agent's conversation, once the project's canvas has opened it. */
export interface CanvasLinks {
  conversationId: string | null;
}

export type ApplyOutcome = { canvas: CanvasDoc; state: "applied" } | { canvas: CanvasDoc; state: "pending"; summary: string };

/** Stale is its own error so a route can say "refresh" rather than "invalid". */
export class StaleChangeError extends CanvasError {}

export const STALE_MESSAGE = "The canvas changed. Refresh the proposal before applying.";

/**
 * The canvas documents and their versions, in the plugin's own storage. Writes
 * for one project run one at a time, so two batches never read the same
 * revision and both write.
 */
export class CanvasStore {
  private queues = new Map<string, Promise<unknown>>();

  constructor(
    private storage: PluginStorage,
    private changed: (projectId: string) => void = () => {},
    private now: () => string = () => new Date().toISOString(),
  ) {}

  async read(projectId: string): Promise<CanvasDoc> {
    return readCanvas(projectId, await this.storage.get(DOCS, projectId));
  }

  async versions(projectId: string): Promise<CanvasVersion[]> {
    const value = await this.storage.get(HISTORY, projectId);
    return Array.isArray(value) ? (value as CanvasVersion[]) : [];
  }

  async history(projectId: string): Promise<VersionSummary[]> {
    return (await this.versions(projectId)).map(({ revision, title, author, at }) => ({ revision, title, author, at }));
  }

  async version(projectId: string, revision: number): Promise<CanvasVersion | null> {
    return (await this.versions(projectId)).find((version) => version.revision === revision) ?? null;
  }

  async links(projectId: string): Promise<CanvasLinks> {
    const value = (await this.storage.get(LINKS, projectId)) as Partial<CanvasLinks> | null;
    return { conversationId: value?.conversationId ?? null };
  }

  async setLinks(projectId: string, patch: Partial<CanvasLinks>): Promise<CanvasLinks> {
    return this.serial(projectId, async () => {
      const next = { ...(await this.links(projectId)), ...patch };
      await this.storage.put(LINKS, projectId, next);
      this.changed(projectId);
      return next;
    });
  }

  /** The document with its pending change applied, for comparing before accepting. */
  async preview(doc: CanvasDoc): Promise<CanvasDoc | null> {
    if (!doc.pending) return null;
    try {
      return applyOps(doc, doc.pending.ops, doc.pending.author ?? "agent");
    } catch {
      return null;
    }
  }

  /**
   * Apply a batch. A user's batch, and an agent's that stays inside its own
   * open proposals, becomes a new version. Any other agent batch is checked
   * against the document and kept as the pending change for the user to
   * apply or dismiss. It joins a pending change made against the same
   * revision (an agent rendering several screens proposes them together) and
   * replaces one the canvas has moved past.
   */
  async apply(projectId: string, input: unknown, author: Author, title?: string, draft = false): Promise<ApplyOutcome> {
    const ops = CanvasOps.parse(input);
    return this.serial(projectId, async () => {
      const doc = await this.read(projectId);
      const summary = title?.trim() || describeOps(doc, ops);
      if (draft || (author === "agent" && !agentAppliesDirectly(doc, ops))) {
        if (doc.pending && (doc.pending.author ?? "agent") !== author && doc.pending.baseRevision === doc.revision) {
          throw new CanvasError(draft ? "The agent has a change waiting. Apply or dismiss it before drafting edits." : "Your draft is waiting. Commit or discard it before the agent edits.");
        }
        const earlier = doc.pending?.baseRevision === doc.revision && (doc.pending.author ?? "agent") === author ? doc.pending : null;
        const combined = earlier ? [...earlier.ops, ...ops] : ops;
        applyOps(doc, combined, author); // refuse a batch that would not apply now
        const pending = earlier
          ? { ...earlier, summary: `${earlier.summary}; ${summary}`.slice(0, 500), ops: combined }
          : { id: `change_${doc.revision}_${Date.now().toString(36)}`, summary, ops, baseRevision: doc.revision, createdAt: this.now(), author };
        const next = { ...doc, pending, updatedAt: this.now() };
        await this.storage.put(DOCS, projectId, next);
        this.changed(projectId);
        return { canvas: next, state: "pending", summary };
      }
      return { canvas: await this.commit(doc, applyOps(doc, ops, author), summary, author), state: "applied" };
    });
  }

  /** Put an earlier version back as a new one; history is never rewritten. */
  async restore(projectId: string, revision: number, title?: string): Promise<CanvasDoc> {
    return this.serial(projectId, async () => {
      const doc = await this.read(projectId);
      const version = await this.version(projectId, revision);
      if (!version) throw new CanvasError(`Version ${revision} is no longer kept.`);
      return this.commit(doc, { ...doc, rooms: version.rooms, frames: version.frames }, title?.trim() || `Restored version ${revision}`, "user");
    });
  }

  async decide(projectId: string, decision: "accept" | "dismiss" | "refresh"): Promise<CanvasDoc> {
    return this.serial(projectId, async () => {
      const doc = await this.read(projectId);
      const pending = doc.pending;
      if (!pending) throw new CanvasError("There is no agent change waiting for review.");
      if (decision === "dismiss") {
        const next = { ...doc, pending: null, updatedAt: this.now() };
        await this.storage.put(DOCS, projectId, next);
        this.changed(projectId);
        return next;
      }
      if (decision === "refresh") {
        try {
          applyOps(doc, pending.ops, "agent");
        } catch (err) {
          throw new CanvasError(`The proposal no longer applies: ${err instanceof Error ? err.message : String(err)} Dismiss it and ask the agent again.`);
        }
        const next = { ...doc, pending: { ...pending, baseRevision: doc.revision }, updatedAt: this.now() };
        await this.storage.put(DOCS, projectId, next);
        this.changed(projectId);
        return next;
      }
      if (pending.baseRevision !== doc.revision) throw new StaleChangeError(STALE_MESSAGE);
      const by = pending.author ?? "agent";
      const applied = applyOps(doc, pending.ops, by);
      return this.commit(doc, { ...applied, pending: null }, `${pending.summary} · ${by === "user" ? "committed" : "accepted"}`, by);
    });
  }

  private async commit(before: CanvasDoc, after: CanvasDoc, title: string, author: Author): Promise<CanvasDoc> {
    const at = this.now();
    const next: CanvasDoc = { ...after, revision: before.revision + 1, updatedAt: at };
    const history = await this.versions(before.projectId);
    // The first edit also keeps where the canvas started, so it can be undone.
    if (!history.length) history.push(versionOf(before, before.revision === 0 ? "Empty canvas" : "Before history was kept", "user", at));
    history.push(versionOf(next, title, author, at));
    await this.storage.put(HISTORY, before.projectId, history.slice(-HISTORY_LIMIT));
    await this.storage.put(DOCS, before.projectId, next);
    this.changed(before.projectId);
    return next;
  }

  private serial<T>(projectId: string, work: () => Promise<T>): Promise<T> {
    const previous = this.queues.get(projectId) ?? Promise.resolve();
    const run = previous.then(work, work);
    const settled = run.catch(() => undefined);
    this.queues.set(projectId, settled);
    void settled.then(() => {
      if (this.queues.get(projectId) === settled) this.queues.delete(projectId);
    });
    return run;
  }
}

export type { CanvasOp };
