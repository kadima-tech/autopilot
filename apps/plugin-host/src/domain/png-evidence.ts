import { inflateSync } from "node:zlib";

/**
 * Read and sanity-check a PNG before it is attached to a run as evidence.
 *
 * A screenshot is only evidence when it shows a real surface. A locked or
 * asleep screen, a window that never repainted and a placeholder renderer all
 * produce a blank PNG. `blankPngReason` decodes the common screenshot formats
 * (8-bit RGB/RGBA, no interlace) and refuses an image that is one flat colour,
 * fully transparent, or too small to be a screenshot. An image it cannot
 * decode is left to the normal image validation rather than guessed at.
 */
export interface PngInfo {
  width: number;
  height: number;
  bitDepth: number;
  colorType: number;
  interlace: number;
}

function readU32(buffer: Buffer, offset: number): number {
  return buffer.readUInt32BE(offset);
}

/** The PNG header fields, or null when the bytes are not a PNG. */
export function pngInfo(buffer: Buffer): PngInfo | null {
  if (buffer.length < 33) return null;
  if (buffer[0] !== 0x89 || buffer.toString("ascii", 1, 4) !== "PNG" || buffer[4] !== 0x0d) return null;
  if (buffer.toString("ascii", 12, 16) !== "IHDR") return null;
  return {
    width: readU32(buffer, 16),
    height: readU32(buffer, 20),
    bitDepth: buffer[24] ?? 0,
    colorType: buffer[25] ?? 0,
    interlace: buffer[28] ?? 0,
  };
}

/** A short reason a capture is not a usable PNG, or null when it is one. */
export function pngProblem(buffer: Buffer): string | null {
  if (buffer.length < 8) return "the screenshot was empty";
  if (buffer[0] !== 0x89 || buffer.toString("ascii", 1, 4) !== "PNG") return "the capture was not a PNG";
  if (buffer.length < 33) return "the PNG header is incomplete";
  const info = pngInfo(buffer);
  if (!info) return "the PNG header is incomplete";
  if (info.width < 1 || info.height < 1) return "the screenshot has no pixels";
  return null;
}

function paeth(left: number, up: number, upLeft: number): number {
  const p = left + up - upLeft;
  const pa = Math.abs(p - left);
  const pb = Math.abs(p - up);
  const pc = Math.abs(p - upLeft);
  return pa <= pb && pa <= pc ? left : pb <= pc ? up : upLeft;
}

/**
 * The decoded pixels of an 8-bit, non-interlaced RGB/RGBA PNG as RGB triples.
 * Other PNGs return null: they are valid but not inspected here.
 */
function pixels(buffer: Buffer, info: PngInfo): { rgb: Uint8Array; opaque: boolean } | null {
  if (info.bitDepth !== 8 || info.interlace !== 0 || (info.colorType !== 2 && info.colorType !== 6)) return null;
  const channels = info.colorType === 6 ? 4 : 3;
  const stride = info.width * channels;
  const raw: Buffer[] = [];
  let offset = 8;
  while (offset + 8 <= buffer.length) {
    const length = readU32(buffer, offset);
    const type = buffer.toString("ascii", offset + 4, offset + 8);
    const start = offset + 8;
    if (start + length + 4 > buffer.length) return null;
    if (type === "IDAT") raw.push(buffer.subarray(start, start + length));
    if (type === "IEND") break;
    offset = start + length + 4;
  }
  if (raw.length === 0) return null;
  let inflated: Buffer;
  try {
    inflated = inflateSync(Buffer.concat(raw));
  } catch {
    return null;
  }
  if (inflated.length < info.height * (stride + 1)) return null;
  const rgb = new Uint8Array(info.width * info.height * 3);
  let opaque = false;
  let previous = new Uint8Array(stride);
  let cursor = 0;
  for (let y = 0; y < info.height; y += 1) {
    const filter = inflated[cursor];
    cursor += 1;
    const row = new Uint8Array(stride);
    for (let x = 0; x < stride; x += 1) {
      const left = x >= channels ? row[x - channels] : 0;
      const up = previous[x] ?? 0;
      const upLeft = x >= channels ? (previous[x - channels] ?? 0) : 0;
      const value = inflated[cursor + x] ?? 0;
      row[x] =
        filter === 1
          ? (value + left) & 0xff
          : filter === 2
            ? (value + up) & 0xff
            : filter === 3
              ? (value + Math.floor((left + up) / 2)) & 0xff
              : filter === 4
                ? (value + paeth(left, up, upLeft)) & 0xff
                : value;
    }
    cursor += stride;
    for (let x = 0; x < info.width; x += 1) {
      const source = x * channels;
      const target = (y * info.width + x) * 3;
      rgb[target] = row[source] ?? 0;
      rgb[target + 1] = row[source + 1] ?? 0;
      rgb[target + 2] = row[source + 2] ?? 0;
      if (channels === 3 || (row[source + 3] ?? 0) !== 0) opaque = true;
    }
    previous = row;
  }
  return { rgb, opaque };
}

/**
 * Why a capture is blank or not usable as UI evidence, or null when it holds
 * a real surface. The dominant-colour test tolerates a mostly white product
 * screen: only a frame with no visible detail is refused.
 */
export function blankPngReason(buffer: Buffer): string | null {
  // Other image types have their own validation; only a PNG is inspected.
  if (buffer.length < 8 || buffer[0] !== 0x89 || buffer.toString("ascii", 1, 4) !== "PNG") return null;
  const problem = pngProblem(buffer);
  if (problem) return problem;
  const info = pngInfo(buffer)!;
  if (info.width < 4 || info.height < 4) {
    return `the screenshot is only ${info.width}x${info.height}, too small to show a surface`;
  }
  const decoded = pixels(buffer, info);
  if (!decoded) return null;
  if (!decoded.opaque) return "the screenshot is fully transparent";
  // Quantize to 4 bits per channel: compression noise in a flat frame is not detail.
  const counts = new Map<number, number>();
  const total = info.width * info.height;
  for (let index = 0; index < total; index += 1) {
    const at = index * 3;
    const r = decoded.rgb[at] ?? 0;
    const g = decoded.rgb[at + 1] ?? 0;
    const b = decoded.rgb[at + 2] ?? 0;
    const key = ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4);
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  const dominant = Math.max(...counts.values());
  if (counts.size < 2 || dominant / total >= 0.999) {
    return "the screenshot is blank (one flat colour, as a locked or asleep screen produces)";
  }
  return null;
}
