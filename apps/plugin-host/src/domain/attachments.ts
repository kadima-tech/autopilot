import { createHash, randomUUID } from "node:crypto";
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import path from "node:path";
import {
  MAX_ATTACHMENTS,
  MAX_ATTACHMENT_BYTES,
  MAX_ATTACHMENT_TOTAL_BYTES,
  AttachmentRef,
} from "@autopilot/contracts";
import type { Db } from "../db";

/**
 * Control-plane handling for images attached to tasks and steering messages.
 *
 * The browser sends base64 and the bytes are written to a content-addressed
 * store on disk (<dataDir>/attachments/<prefix>/<sha256>). The database keeps
 * only metadata: a base64 column made every attachment cost memory in the
 * embedded database, and enough images made it abort.
 *
 * The store is content-addressed, so the same screenshot attached twice is one
 * file, and a file's name proves its contents.
 */
export interface PreparedAttachment extends AttachmentRef {
  data: string;
}

/** SVG is deliberately absent: it can carry script, and it is served inline. */
const IMAGE_MIME = /^image\/(png|jpe?g|gif|webp|avif)$/i;

/** Decoded size of a base64 payload. */
export function base64ByteLength(base64: string): number {
  const padding = base64.endsWith("==") ? 2 : base64.endsWith("=") ? 1 : 0;
  return Math.floor((base64.length * 3) / 4) - padding;
}

/**
 * Validate and normalise browser-supplied images before anything is written.
 *
 * Doing this up front means a bad attachment fails the command with a useful
 * message instead of leaving a half-created workstream behind.
 */
export function prepareAttachments(inputs: unknown): PreparedAttachment[] {
  if (inputs == null) return [];
  if (!Array.isArray(inputs)) throw new Error("Attachments must be a list");
  if (inputs.length > MAX_ATTACHMENTS) {
    throw new Error(`At most ${MAX_ATTACHMENTS} images can be attached`);
  }

  let total = 0;
  return inputs.map((raw, index) => {
    const input = (raw ?? {}) as { name?: unknown; mimeType?: unknown; data?: unknown };
    const name = String(input.name ?? "").trim().slice(0, 200) || `image-${index + 1}`;
    const mimeType = String(input.mimeType ?? "").trim().toLowerCase();
    if (!IMAGE_MIME.test(mimeType)) {
      throw new Error(`"${name}" is not a supported image type (use PNG, JPEG, GIF, WebP, or AVIF)`);
    }

    let data = String(input.data ?? "");
    // Accept a data URL from the browser as well as the bare base64 payload.
    if (data.startsWith("data:")) {
      const comma = data.indexOf(",");
      data = comma >= 0 ? data.slice(comma + 1) : "";
    }
    data = data.replace(/\s+/g, "");
    if (!data || !/^[A-Za-z0-9+/]+={0,2}$/.test(data)) {
      throw new Error(`"${name}" is not valid image data`);
    }

    const size = base64ByteLength(data);
    if (size <= 0) throw new Error(`"${name}" is empty`);
    if (size > MAX_ATTACHMENT_BYTES) {
      throw new Error(`"${name}" is larger than ${Math.round(MAX_ATTACHMENT_BYTES / (1024 * 1024))} MB`);
    }
    total += size;
    if (total > MAX_ATTACHMENT_TOTAL_BYTES) {
      throw new Error(`Attachments are limited to ${Math.round(MAX_ATTACHMENT_TOTAL_BYTES / (1024 * 1024))} MB in total`);
    }

    return {
      id: `att_${randomUUID().replace(/-/g, "").slice(0, 10)}`,
      name,
      mimeType,
      size,
      data,
    };
  });
}

/** Root of the blob store; set once at boot. */
let blobRoot: string | null = null;

export function configureAttachmentStore(dataDir: string): void {
  blobRoot = path.join(dataDir, "attachments");
}

function storeRoot(): string {
  if (!blobRoot) throw new Error("The attachment store is not configured");
  return blobRoot;
}

/** Where a blob lives: a two-character fan-out keeps directories small. */
export function attachmentBlobPath(sha256: string): string {
  return path.join(storeRoot(), sha256.slice(0, 2), sha256);
}

/** The content digest a blob is stored under; equal bytes give equal digests. */
export function attachmentDigest(base64: string): string {
  return createHash("sha256").update(Buffer.from(base64, "base64")).digest("hex");
}

/** Write base64 bytes and return their digest and size. */
export async function storeAttachmentBlob(base64: string): Promise<{ sha256: string; size: number }> {
  const bytes = Buffer.from(base64, "base64");
  const sha256 = attachmentDigest(base64);
  const target = attachmentBlobPath(sha256);
  await mkdir(path.dirname(target), { recursive: true });
  try {
    // Content-addressed: an existing file with this name has these bytes.
    await readFile(target);
  } catch {
    const temporary = `${target}.${randomUUID()}.tmp`;
    await writeFile(temporary, bytes);
    await rename(temporary, target);
  }
  return { sha256, size: bytes.length };
}

/** Read a stored blob. */
export async function readAttachmentBlob(sha256: string): Promise<Buffer> {
  return readFile(attachmentBlobPath(sha256));
}

/** Metadata that is safe to put in the event log. */
export function attachmentRefs(prepared: PreparedAttachment[]): AttachmentRef[] {
  return prepared.map(({ data: _data, ...ref }) => ref);
}

/** The stored metadata for attachment ids, including bytes that can no longer be read. */
export async function attachmentMetadata(
  db: Db,
  ids: string[],
): Promise<Array<{ id: string; name: string; mimeType: string; size: number }>> {
  if (ids.length === 0) return [];
  const rows = await db.rows<Record<string, any>>(
    `select id, name, mime_type, size from attachments where id = any($1)`,
    [ids],
  );
  return rows.map((row) => ({
    id: String(row.id),
    name: String(row.name),
    mimeType: String(row.mime_type),
    size: Number(row.size) || 0,
  }));
}

export async function insertAttachments(
  db: Db,
  prepared: PreparedAttachment[],
  scope: { workstreamId?: string | null; taskId?: string | null; runId?: string | null },
): Promise<void> {
  for (const attachment of prepared) {
    const stored = await storeAttachmentBlob(attachment.data);
    await db.rows(
      `insert into attachments (id, workstream_id, task_id, run_id, name, mime_type, size, storage, sha256)
       values ($1,$2,$3,$4,$5,$6,$7,'file',$8)`,
      [
        attachment.id,
        scope.workstreamId ?? null,
        scope.taskId ?? null,
        scope.runId ?? null,
        attachment.name,
        attachment.mimeType,
        stored.size,
        stored.sha256,
      ],
    );
  }
}

/**
 * The images a run works from: its own task's, then those of the workstream's
 * earlier tasks.
 *
 * Each follow-up message is a new task, so a task-scoped lookup gave a
 * continuation only the images on its own message: the screenshot the work
 * started from (a bug report's, or one the user attached) was gone. Images a
 * run published are not linked to a task, so they never come back as input.
 * Earlier images are kept oldest first, since those are what the work started
 * from, within `MAX_ATTACHMENT_TOTAL_BYTES` on top of the run's own.
 */
export async function runInputAttachmentIds(db: Db, taskId: string): Promise<string[]> {
  const rows = await db.rows<{ id: string; task_id: string; size: number }>(
    `select a.id, a.task_id, a.size
       from attachments a
       join tasks t on t.id = a.task_id
       join tasks current on current.id = $1
      where t.workstream_id = current.workstream_id
        and (t.id = current.id or t.created_at < current.created_at)
      order by t.created_at asc, a.created_at asc`,
    [taskId],
  );
  const own = rows.filter((row) => row.task_id === taskId).map((row) => row.id);
  const earlier: string[] = [];
  let total = 0;
  for (const row of rows) {
    if (row.task_id === taskId) continue;
    const size = Number(row.size) || 0;
    if (total + size > MAX_ATTACHMENT_TOTAL_BYTES) continue;
    total += size;
    earlier.push(row.id);
  }
  return [...earlier, ...own];
}

/**
 * Attach already-stored images to the task/run that will execute them.
 *
 * Steering messages are stored before a follow-up run exists, so linking has
 * to be a second step. The workstream guard prevents an id from another
 * workstream being smuggled into a continuation.
 */
export async function linkAttachments(
  db: Db,
  ids: string[],
  scope: { workstreamId: string; taskId: string; runId: string },
): Promise<void> {
  for (const id of ids) {
    await db.rows(
      `update attachments set task_id = $2, run_id = $3
        where id = $1 and workstream_id = $4`,
      [id, scope.taskId, scope.runId, scope.workstreamId],
    );
  }
}

export interface StoredAttachment {
  name: string;
  mimeType: string;
  bytes: Buffer;
}

/**
 * Read one attachment's bytes.
 *
 * Rows written before the move still carry base64 in `data`; they are served and
 * backfilled from here, so an upgrade is not a migration outage.
 */
export async function readAttachment(db: Db, id: string): Promise<StoredAttachment | null> {
  const row = await db.one<Record<string, any>>(
    `select name, mime_type, storage, sha256, data from attachments where id = $1`,
    [id],
  );
  if (!row) return null;

  if (row.storage === "file" && row.sha256) {
    try {
      return { name: String(row.name), mimeType: String(row.mime_type), bytes: await readAttachmentBlob(String(row.sha256)) };
    } catch {
      return null;
    }
  }

  const bytes = Buffer.from(String(row.data ?? ""), "base64");
  if (bytes.length === 0) return null;
  return { name: String(row.name), mimeType: String(row.mime_type), bytes };
}

/**
 * Attachment references a turn's user message recorded. Planning, breakout,
 * design and supervisor messages have no task row, so the event log is the
 * record that says which images belong to the turn being leased.
 */
export async function attachmentRefsForTurn(
  db: Db,
  surface: string,
  chatId: string,
  turnId: string,
): Promise<AttachmentRef[]> {
  const row = await db.one<Record<string, any>>(
    `select payload->'attachments' as attachments from events
      where chat_surface = $1 and chat_id = $2 and turn_id = $3 and type = 'user.message'
      order by seq desc limit 1`,
    [surface, chatId, turnId],
  );
  const raw = Array.isArray(row?.attachments) ? row.attachments : [];
  return raw.flatMap((value: unknown) => {
    const parsed = AttachmentRef.safeParse(value);
    return parsed.success ? [parsed.data] : [];
  });
}

/**
 * The attachments the reviewer sent in earlier turns of a chat, oldest first,
 * so a design agent that starts each turn fresh still sees the screenshots the
 * conversation was about.
 */
export async function attachmentRefsBeforeTurn(
  db: Db,
  surface: string,
  chatId: string,
  turnId: string,
): Promise<AttachmentRef[]> {
  const rows = await db.rows<Record<string, any>>(
    `select payload->'attachments' as attachments from events
      where chat_surface = $1 and chat_id = $2 and turn_id <> $3 and type = 'user.message'
      order by seq asc`,
    [surface, chatId, turnId],
  );
  const seen = new Set<string>();
  return rows.flatMap((row) =>
    (Array.isArray(row.attachments) ? row.attachments : []).flatMap((value: unknown) => {
      const parsed = AttachmentRef.safeParse(value);
      if (!parsed.success || seen.has(parsed.data.id)) return [];
      seen.add(parsed.data.id);
      return [parsed.data];
    }),
  );
}

/** The attachments a turn's user message recorded, as base64 for its lease. */
export async function attachmentPayloadsForTurn(
  db: Db,
  surface: string,
  chatId: string,
  turnId: string,
): Promise<Array<{ id: string; name: string; mimeType: string; size: number; data: string }>> {
  const refs = await attachmentRefsForTurn(db, surface, chatId, turnId);
  return attachmentPayloads(db, refs.map((ref) => ref.id));
}

/** The attachments a lease hands to a worker, as base64. */
export async function attachmentPayloads(
  db: Db,
  ids: string[],
): Promise<Array<{ id: string; name: string; mimeType: string; size: number; data: string }>> {
  const payloads: Array<{ id: string; name: string; mimeType: string; size: number; data: string }> = [];
  for (const id of ids) {
    const stored = await readAttachment(db, id);
    if (!stored) continue;
    payloads.push({
      id,
      name: stored.name,
      mimeType: stored.mimeType,
      size: stored.bytes.length,
      data: stored.bytes.toString("base64"),
    });
  }
  return payloads;
}

/**
 * Move legacy base64 rows to the blob store.
 *
 * Batched and idempotent: it runs at boot, and a restart resumes where it
 * stopped. Each row keeps its id, so every reference in the event log and every
 * existing URL keeps working.
 */
export async function backfillAttachmentBlobs(
  db: Db,
  log: (message: string) => void = () => {},
  onMoved?: () => void,
): Promise<number> {
  let moved = 0;
  for (;;) {
    const rows = await db.rows<Record<string, any>>(
      `select id, data from attachments where storage = 'db' and data is not null limit 25`,
    );
    if (rows.length === 0) break;
    for (const row of rows) {
      const stored = await storeAttachmentBlob(String(row.data));
      await db.rows(`update attachments set storage = 'file', sha256 = $2, data = null, size = $3 where id = $1`, [
        String(row.id),
        stored.sha256,
        stored.size,
      ]);
      moved += 1;
    }
    onMoved?.();
    log(`[api] moved ${moved} attachment(s) out of the database`);
  }
  return moved;
}
