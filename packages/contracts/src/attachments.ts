import { z } from "zod";

/*
 * Ids and image references, kept in a leaf module (zod only) so modules that
 * `index` re-exports, such as the PM report contract, can use them in their
 * schemas without an import cycle through `index`.
 */

export const Id = z.string().min(1);

/**
 * Images are attached at the moment a task is created or a steering message
 * is sent. They are stored by the control plane and referenced by id in the
 * event log, so replaying a workstream does not depend on the browser that
 * uploaded the image.
 */
export const MAX_ATTACHMENTS = 6;
export const MAX_ATTACHMENT_BYTES = 6 * 1024 * 1024;
export const MAX_ATTACHMENT_TOTAL_BYTES = 16 * 1024 * 1024;

export const AttachmentRef = z.object({
  id: Id,
  name: z.string(),
  mimeType: z.string(),
  size: z.number(),
});
export type AttachmentRef = z.infer<typeof AttachmentRef>;

/** An attachment plus the base64 payload, sent to the worker with a lease. */
export interface AttachmentData extends AttachmentRef {
  data: string;
}

/**
 * An image produced by an agent run, rather than supplied by the user.
 *
 * It is stored exactly like a user attachment (same table, same
 * `/api/attachments/:id` route) and is referenced by id from the event log. The
 * caption is what makes a screenshot readable on a completed task: "before",
 * "after", "mobile checkout" — the image itself cannot say which it is.
 */
export const ImageOutput = AttachmentRef.extend({
  caption: z.string().default(""),
});
export type ImageOutput = z.infer<typeof ImageOutput>;

/** A run may publish a gallery's worth of screenshots, but not an unlimited dump. */
export const MAX_RUN_IMAGES = 12;

/** Read one image reference from an untrusted event payload. */
export function parseImageOutput(value: unknown): ImageOutput | null {
  const parsed = ImageOutput.safeParse(value);
  return parsed.success ? parsed.data : null;
}

/**
 * Read a gallery of image references from an untrusted event payload.
 *
 * Malformed entries are dropped rather than failing the whole run: a completed
 * task must still render when one screenshot reference is broken, and duplicate
 * ids must not paint the same image twice.
 */
export function parseImageOutputs(value: unknown): ImageOutput[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const images: ImageOutput[] = [];
  for (const item of value) {
    const image = parseImageOutput(item);
    if (!image || seen.has(image.id)) continue;
    seen.add(image.id);
    images.push(image);
  }
  return images;
}
