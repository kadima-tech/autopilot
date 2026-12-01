import { MAX_ATTACHMENTS, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_TOTAL_BYTES } from "@autopilot/contracts";
import { base64ByteLength } from "./attachments";

/**
 * Images embedded in a tracker ticket's description.
 *
 * A bug report carries its screenshot as a link (`![Screenshot](https://…)`)
 * that only the tracker's credential can open: the repository is private, or
 * the host wants a session. The agent sees nothing but the URL, and its
 * sandbox usually has no network and never has the tracker's token. So when
 * work starts on a ticket the control plane downloads those images with the
 * tracker connection's credential and hands them to the run as ordinary
 * attachments, exactly like images the user attached in the app.
 */

/** One image reference found in a ticket's markdown or HTML. */
export interface TicketImageReference {
  url: string;
  /** Alt text, else the file name in the URL; what the agent is told the image is. */
  name: string;
}

/** A downloaded image, in the shape `prepareAttachments` accepts. */
export interface TicketImage {
  name: string;
  mimeType: string;
  /** Base64. */
  data: string;
}

/** What a tracker downloads an image with; tests pass a fake. */
export type TicketImageFetch = (
  input: string,
  init?: { headers?: Record<string, string>; redirect?: "follow"; signal?: AbortSignal },
) => Promise<{
  ok: boolean;
  status: number;
  headers?: { get(name: string): string | null };
  arrayBuffer(): Promise<ArrayBuffer>;
}>;

const MARKDOWN_IMAGE = /!\[([^\]]*)\]\(\s*<?([^\s)>]+)>?(?:\s+["'][^"']*["'])?\s*\)/g;
const HTML_IMAGE = /<img\b[^>]*>/gi;
const HTML_ATTRIBUTE = (name: string) => new RegExp(`\\b${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, "i");

function attribute(tag: string, name: string): string {
  const match = HTML_ATTRIBUTE(name).exec(tag);
  return (match?.[1] ?? match?.[2] ?? match?.[3] ?? "").trim();
}

function decodeEntities(value: string): string {
  return value.replace(/&amp;/g, "&").replace(/&quot;/g, '"').replace(/&#39;/g, "'");
}

function nameFor(url: URL, alt: string): string {
  const label = alt.replace(/\s+/g, " ").trim();
  if (label) return label.slice(0, 200);
  const file = decodeURIComponent(url.pathname.split("/").filter(Boolean).pop() ?? "");
  return file.slice(0, 200) || "image";
}

/** The http(s) images a ticket body embeds, in order, without duplicates. */
export function ticketImageReferences(markdown: string | null | undefined): TicketImageReference[] {
  const text = String(markdown ?? "");
  const found: Array<{ index: number; url: string; alt: string }> = [];
  for (const match of text.matchAll(MARKDOWN_IMAGE)) {
    found.push({ index: match.index ?? 0, url: match[2] ?? "", alt: match[1] ?? "" });
  }
  for (const match of text.matchAll(HTML_IMAGE)) {
    const tag = match[0];
    found.push({ index: match.index ?? 0, url: decodeEntities(attribute(tag, "src")), alt: decodeEntities(attribute(tag, "alt")) });
  }
  found.sort((a, b) => a.index - b.index);

  const seen = new Set<string>();
  const references: TicketImageReference[] = [];
  for (const { url: raw, alt } of found) {
    let url: URL;
    try {
      url = new URL(raw);
    } catch {
      continue;
    }
    if (url.protocol !== "https:" && url.protocol !== "http:") continue;
    if (seen.has(url.href)) continue;
    seen.add(url.href);
    references.push({ url: url.href, name: nameFor(url, alt) });
  }
  return references;
}

/** SVG is excluded for the same reason user attachments exclude it: it can carry script. */
function sniffImageType(bytes: Buffer): string | null {
  if (bytes.length >= 8 && bytes.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))) {
    return "image/png";
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return "image/jpeg";
  if (bytes.length >= 6 && /^GIF8[79]a$/.test(bytes.subarray(0, 6).toString("latin1"))) return "image/gif";
  if (bytes.length >= 12 && bytes.subarray(0, 4).toString("latin1") === "RIFF" && bytes.subarray(8, 12).toString("latin1") === "WEBP") {
    return "image/webp";
  }
  if (bytes.length >= 12 && bytes.subarray(4, 8).toString("latin1") === "ftyp" && /^avi[fs]$/.test(bytes.subarray(8, 12).toString("latin1"))) {
    return "image/avif";
  }
  return null;
}

/**
 * Download one image. Returns null for anything that is not a supported image
 * within the attachment size limit: a ticket's broken link must not stop the
 * work from starting.
 *
 * The type comes from the bytes, not the response header: GitHub's raw content
 * API answers `application/octet-stream` for a PNG.
 */
export async function downloadTicketImage(
  fetchImpl: TicketImageFetch,
  request: { url: string; name: string; headers?: Record<string, string> },
  options: { timeoutMs?: number } = {},
): Promise<TicketImage | null> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), options.timeoutMs ?? 15_000);
  try {
    const response = await fetchImpl(request.url, {
      headers: request.headers ?? {},
      redirect: "follow",
      signal: controller.signal,
    });
    if (!response.ok) return null;
    const declared = Number(response.headers?.get("content-length") ?? 0);
    if (declared > MAX_ATTACHMENT_BYTES) return null;
    const bytes = Buffer.from(await response.arrayBuffer());
    if (bytes.length === 0 || bytes.length > MAX_ATTACHMENT_BYTES) return null;
    const mimeType = sniffImageType(bytes);
    if (!mimeType) return null;
    return { name: request.name, mimeType, data: bytes.toString("base64") };
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

/** How a tracker asks for one image URL, or null for a URL it will not fetch (its token stays on its own hosts). */
export type TicketImageRequest = (url: string) => { url: string; headers: Record<string, string> } | null;

/** Download the images a ticket body embeds, at most as many as can be attached. */
export async function downloadTicketImages(
  markdown: string,
  fetchImpl: TicketImageFetch,
  requestFor: TicketImageRequest,
): Promise<TicketImage[]> {
  const downloads = ticketImageReferences(markdown)
    .slice(0, MAX_ATTACHMENTS)
    .map((reference) => {
      const request = requestFor(reference.url);
      return request ? downloadTicketImage(fetchImpl, { ...request, name: reference.name }) : Promise.resolve(null);
    });
  return (await Promise.all(downloads)).filter((image): image is TicketImage => image !== null);
}

/** An attachment's bytes as plain base64, whether it was sent as a data URL or not. */
function base64Of(raw: unknown): string {
  const data = String((raw as { data?: unknown } | null)?.data ?? "");
  const comma = data.startsWith("data:") ? data.indexOf(",") : -1;
  return comma >= 0 ? data.slice(comma + 1) : data;
}

/**
 * Add a ticket's images after the user's own attachments, keeping within the
 * attachment count and total size so they can never make a start fail. An
 * image already attached under its name (a continued workstream brings the
 * ticket's images along) is not added twice.
 */
export function withTicketImages<T>(attachments: T[], images: TicketImage[]): Array<T | TicketImage> {
  const merged: Array<T | TicketImage> = [...attachments];
  const key = (raw: unknown) => `${String((raw as { name?: unknown } | null)?.name ?? "")}\n${base64Of(raw)}`;
  const present = new Set(attachments.map(key));
  let total = attachments.reduce<number>((sum, raw) => sum + base64ByteLength(base64Of(raw)), 0);
  for (const image of images) {
    if (merged.length >= MAX_ATTACHMENTS) break;
    if (present.has(key(image))) continue;
    const size = base64ByteLength(image.data);
    if (total + size > MAX_ATTACHMENT_TOTAL_BYTES) continue;
    total += size;
    present.add(key(image));
    merged.push(image);
  }
  return merged;
}
