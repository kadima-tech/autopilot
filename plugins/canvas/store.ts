import type { PluginStorage } from "@autopilot/plugin-api";
import {
  agentAppliesDirectly,
  applyOps,
  CanvasError,
  CanvasOps,
  describeOps,
  emptyCanvas,
  HISTORY_LIMIT,
  readCanvas,
  versionOf,
  type Author,
  type CanvasDoc,
  type CanvasOp,
  type CanvasVersion,
} from "./canvas";
import { readLink, refuseOnIsolated, type TicketLink } from "./tickets";

const DOCS = "canvas";
/** Per project: the version list (summaries); each version's rooms and frames are their own value in VERSIONS. */
const HISTORY = "history";
const VERSIONS = "version";
/** Per isolated canvas: the design ticket's link (its view and the chosen proposal). */
const TICKETS = "ticket";

/**
 * A plugin's stored value is at most 256 KB, and a canvas of screens rebuilt
 * from elements is larger (a screen is 10-30 KB). A large value is kept as
 * parts: the key holds `{parts: n}` and `key.part0…` hold its JSON in pieces.
 * 60 000 characters stay under the limit even when every one is escaped or
 * multi-byte.
 */
const PART_CHARS = 60_000;

interface Parted {
  parts: number;
}

function isParted(value: unknown): value is Parted {
  return typeof value === "object" && value !== null && !Array.isArray(value) && Object.keys(value).length === 1 && typeof (value as Parted).parts === "number";
}

export async function readLarge(storage: PluginStorage, collection: string, key: string): Promise<unknown> {
  const head = await storage.get(collection, key);
  if (!isParted(head)) return head;
  const pieces = await Promise.all(Array.from({ length: head.parts }, (_, i) => storage.get(collection, `${key}.part${i}`)));
  return JSON.parse(pieces.map((piece) => (typeof piece === "string" ? piece : "")).join(""));
}

export async function writeLarge(storage: PluginStorage, collection: string, key: string, value: unknown): Promise<void> {
  const before = await storage.get(collection, key);
  const json = JSON.stringify(value ?? null);
  const parts = json.length > PART_CHARS ? Math.ceil(json.length / PART_CHARS) : 0;
  for (let i = 0; i < parts; i++) await storage.put(collection, `${key}.part${i}`, json.slice(i * PART_CHARS, (i + 1) * PART_CHARS));
  await storage.put(collection, key, parts ? { parts } : (value ?? null));
  for (let i = parts; i < (isParted(before) ? before.parts : 0); i++) await storage.delete(collection, `${key}.part${i}`);
}

export async function deleteLarge(storage: PluginStorage, collection: string, key: string): Promise<void> {
  const head = await storage.get(collection, key);
  for (let i = 0; i < (isParted(head) ? head.parts : 0); i++) await storage.delete(collection, `${key}.part${i}`);
  await storage.delete(collection, key);
}

/** What a version list entry carries; the frames are read one version at a time. */
export interface VersionSummary {
  revision: number;
  title: string;
  author: Author;
  at: string;
}

/** The canvas agent's conversation, once the project's canvas has opened it (the core's canvas-kind conversation). */
export interface CanvasLinks {
  conversationId: string | null;
}

export type ApplyOutcome = { canvas: CanvasDoc; state: "applied" } | { canvas: CanvasDoc; state: "pending"; summary: string };

/** Stale is its own error so a route can say "refresh" rather than "invalid". */
export class StaleChangeError extends CanvasError {}

export const STALE_MESSAGE = "The canvas changed. Refresh the proposal before applying.";

/** The history title of a design ticket's reset. */
export const RESET_TITLE = "Reset the proposals to start over";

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
    return readCanvas(projectId, await readLarge(this.storage, DOCS, projectId));
  }

  /**
   * The version list. History written before versions were kept one per
   * value is a list of whole versions; it reads the same.
   */
  async history(projectId: string): Promise<VersionSummary[]> {
    const value = await this.storage.get(HISTORY, projectId);
    return Array.isArray(value) ? (value as VersionSummary[]).map(({ revision, title, author, at }) => ({ revision, title, author, at })) : [];
  }

  async version(projectId: string, revision: number): Promise<CanvasVersion | null> {
    const value = await this.storage.get(HISTORY, projectId);
    if (!Array.isArray(value)) return null;
    const entry = (value as (VersionSummary & Partial<CanvasVersion>)[]).find((candidate) => candidate.revision === revision);
    if (!entry) return null;
    if (entry.frames) return entry as CanvasVersion;
    const kept = (await readLarge(this.storage, VERSIONS, versionKey(projectId, revision))) as Pick<CanvasVersion, "rooms" | "frames"> | null;
    return kept ? { ...entry, rooms: kept.rooms, frames: kept.frames } : null;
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
   *
   * A design ticket's isolated canvas (`isolated`) holds only its agent's
   * proposals, so every batch there applies at once; it refuses an app room
   * and a merge, so it can never change the application canvas.
   */
  async apply(projectId: string, input: unknown, author: Author, title?: string, draft = false, isolated = false): Promise<ApplyOutcome> {
    const ops = CanvasOps.parse(input);
    if (isolated) refuseOnIsolated(ops);
    return this.serial(projectId, async () => {
      const doc = await this.read(projectId);
      const summary = title?.trim() || describeOps(doc, ops);
      if (!isolated && (draft || (author === "agent" && !agentAppliesDirectly(doc, ops)))) {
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
        await writeLarge(this.storage, DOCS, projectId, next);
        this.changed(projectId);
        return { canvas: next, state: "pending", summary };
      }
      return { canvas: await this.commit(doc, applyOps(doc, ops, author), summary, author), state: "applied" };
    });
  }

  /** A design ticket's link, kept beside its isolated canvas; null before it is picked up. */
  async link(key: string): Promise<TicketLink | null> {
    return readLink(await this.storage.get(TICKETS, key));
  }

  /** Change a design ticket's link; the first change picks the ticket up. */
  async setLink(key: string, change: Partial<Omit<TicketLink, "pickedAt">>): Promise<TicketLink> {
    return this.serial(key, async () => {
      const before = await this.link(key);
      const next: TicketLink = { view: before?.view ?? null, chosen: before?.chosen ?? null, approved: before?.approved ?? null, pickedAt: before?.pickedAt || this.now(), ...change };
      await this.storage.put(TICKETS, key, next);
      this.changed(key);
      return next;
    });
  }

  /**
   * Reset a design ticket's isolated canvas to zero: no rounds, no
   * proposals, nothing pending and nothing chosen. It is a new version, so
   * history keeps what was there. A document that no longer reads starts
   * from an empty one, so a broken canvas can be recovered too.
   */
  async resetTicket(key: string): Promise<CanvasDoc> {
    const canvas = await this.serial(key, async () => {
      const doc = await this.read(key).catch(() => emptyCanvas(key, this.now()));
      return this.commit(doc, { ...doc, rooms: [], frames: [], pending: null }, RESET_TITLE, "user");
    });
    await this.setLink(key, { chosen: null });
    return canvas;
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
        await writeLarge(this.storage, DOCS, projectId, next);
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
        await writeLarge(this.storage, DOCS, projectId, next);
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
    const projectId = before.projectId;
    const stored = await this.storage.get(HISTORY, projectId);
    const listed = Array.isArray(stored) ? (stored as (VersionSummary & Partial<CanvasVersion>)[]) : [];
    // History from before versions were kept one per value moves to them now.
    for (const old of listed) if (old.frames) await this.keepVersion(projectId, old as CanvasVersion);
    const history: VersionSummary[] = listed.map(({ revision, title: name, author: by, at: when }) => ({ revision, title: name, author: by, at: when }));
    // The first edit also keeps where the canvas started, so it can be undone.
    if (!history.length) history.push(await this.keepVersion(projectId, versionOf(before, before.revision === 0 ? "Empty canvas" : "Before history was kept", "user", at)));
    history.push(await this.keepVersion(projectId, versionOf(next, title, author, at)));
    const kept = history.slice(-HISTORY_LIMIT);
    for (const dropped of history.slice(0, history.length - kept.length)) await deleteLarge(this.storage, VERSIONS, versionKey(projectId, dropped.revision));
    await this.storage.put(HISTORY, projectId, kept);
    await writeLarge(this.storage, DOCS, projectId, next);
    this.changed(projectId);
    return next;
  }

  /** Keep one version's rooms and frames as their own value; returns its list entry. */
  private async keepVersion(projectId: string, version: CanvasVersion): Promise<VersionSummary> {
    const { revision, title, author, at, rooms, frames } = version;
    await writeLarge(this.storage, VERSIONS, versionKey(projectId, revision), { rooms, frames });
    return { revision, title, author, at };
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

function versionKey(projectId: string, revision: number): string {
  return `${projectId}.${revision}`;
}

export type { CanvasOp };
