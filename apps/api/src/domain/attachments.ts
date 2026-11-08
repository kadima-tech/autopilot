import { randomUUID } from "node:crypto";
import {
  MAX_ATTACHMENTS,
  MAX_ATTACHMENT_BYTES,
  MAX_ATTACHMENT_TOTAL_BYTES,
  type AttachmentRef,
} from "@autopilot/contracts";
import type { Db } from "../db";

/**
 * Control-plane handling for images attached to tasks and steering messages.
 *
 * The browser sends base64, the API stores it in the same database as the event
 * log, and the worker receives it with the lease. Keeping the payload out of
 * the event stream means the log stays cheap to replay while an attachment is
 * still durable.
 */
export interface PreparedAttachment extends AttachmentRef {
  data: string;
}

/** SVG is deliberately absent: it can carry script, and it is served inline. */
const IMAGE_MIME = /^image\/(png|jpe?g|gif|webp|avif)$/i;

function byteLength(base64: string): number {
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

    const size = byteLength(data);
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

/** Metadata that is safe to put in the event log. */
export function attachmentRefs(prepared: PreparedAttachment[]): AttachmentRef[] {
  return prepared.map(({ data: _data, ...ref }) => ref);
}

export async function insertAttachments(
  db: Db,
  prepared: PreparedAttachment[],
  scope: { workstreamId: string; taskId?: string | null; runId?: string | null },
): Promise<void> {
  for (const attachment of prepared) {
    await db.rows(
      `insert into attachments (id, workstream_id, task_id, run_id, name, mime_type, size, data)
       values ($1,$2,$3,$4,$5,$6,$7,$8)`,
      [
        attachment.id,
        scope.workstreamId,
        scope.taskId ?? null,
        scope.runId ?? null,
        attachment.name,
        attachment.mimeType,
        attachment.size,
        attachment.data,
      ],
    );
  }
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
