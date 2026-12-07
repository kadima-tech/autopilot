import assert from "node:assert/strict";
import test from "node:test";
import { deflateSync } from "node:zlib";
import { blankPngReason, pngInfo, pngProblem } from "./png-evidence";

/** A minimal 8-bit RGBA PNG, enough to exercise the evidence check. */
function png(width: number, height: number, pixel: (x: number, y: number) => [number, number, number, number]): Buffer {
  const chunk = (type: string, data: Buffer): Buffer => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(data.length);
    const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(body) >>> 0);
    return Buffer.concat([length, body, crc]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8;
  header[9] = 6;
  const rows: Buffer[] = [];
  for (let y = 0; y < height; y += 1) {
    const row = Buffer.alloc(1 + width * 4);
    for (let x = 0; x < width; x += 1) row.set(pixel(x, y), 1 + x * 4);
    rows.push(row);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(Buffer.concat(rows))),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

function crc32(buffer: Buffer): number {
  let crc = 0xffffffff;
  for (const byte of buffer) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
  }
  return (crc ^ 0xffffffff) >>> 0;
}

const WHITE = png(900, 1200, () => [255, 255, 255, 255]);
const CHECKER = png(900, 1200, (x, y) => ((x >> 4) + (y >> 4)) % 2 === 0 ? [250, 250, 250, 255] : [20, 40, 90, 255]);
const TRANSPARENT = png(900, 1200, () => [0, 0, 0, 0]);

test("a blank or transparent screenshot is refused with a real reason", () => {
  assert.match(blankPngReason(WHITE) ?? "", /blank \(one flat colour/);
  assert.match(blankPngReason(TRANSPARENT) ?? "", /fully transparent/);
});

test("a repainted surface passes, and its viewport is readable", () => {
  assert.equal(blankPngReason(CHECKER), null);
  assert.deepEqual(pngInfo(CHECKER), { width: 900, height: 1200, bitDepth: 8, colorType: 6, interlace: 0 });
  assert.equal(pngProblem(CHECKER), null);
});

test("a tiny capture is not evidence, and a non-PNG is left to normal image validation", () => {
  assert.match(blankPngReason(png(1, 1, () => [255, 0, 0, 255])) ?? "", /too small/);
  assert.equal(blankPngReason(Buffer.from("not an image")), null);
  assert.equal(pngProblem(Buffer.from("not an image")), "the capture was not a PNG");
});
