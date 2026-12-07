import assert from "node:assert/strict";
import test from "node:test";
import { MAX_ATTACHMENTS } from "@autopilot/contracts";
import { attachmentRefs, prepareAttachments } from "./attachments";

// A 1x1 transparent PNG; the payload is irrelevant to the validator beyond
// being valid base64, but keeping it real makes failures easier to read.
const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII=";

test("a valid image is accepted and its metadata is derived", () => {
  const [prepared] = prepareAttachments([{ name: "screenshot.png", mimeType: "image/png", data: PNG }]);
  assert.ok(prepared.id.startsWith("att_"));
  assert.equal(prepared.name, "screenshot.png");
  assert.equal(prepared.mimeType, "image/png");
  assert.equal(prepared.size, Buffer.from(PNG, "base64").length);
});

test("a data URL is accepted and reduced to base64", () => {
  const [prepared] = prepareAttachments([
    { name: "pasted", mimeType: "image/png", data: `data:image/png;base64,${PNG}` },
  ]);
  assert.equal(prepared.data, PNG);
  assert.equal(prepared.name, "pasted");
});

test("non-image and unsafe image types are rejected", () => {
  assert.throws(
    () => prepareAttachments([{ name: "notes.txt", mimeType: "text/plain", data: PNG }]),
    /not a supported image type/i,
  );
  assert.throws(
    () => prepareAttachments([{ name: "vector.svg", mimeType: "image/svg+xml", data: PNG }]),
    /not a supported image type/i,
  );
});

test("malformed base64 is rejected", () => {
  assert.throws(
    () => prepareAttachments([{ name: "broken.png", mimeType: "image/png", data: "not base64!" }]),
    /not valid image data/i,
  );
});

test("too many attachments are rejected before anything is written", () => {
  const many = Array.from({ length: MAX_ATTACHMENTS + 1 }, (_, index) => ({
    name: `image-${index}.png`,
    mimeType: "image/png",
    data: PNG,
  }));
  assert.throws(() => prepareAttachments(many), /at most/i);
});

test("refs contain no image payload", () => {
  const prepared = prepareAttachments([{ name: "one.png", mimeType: "image/png", data: PNG }]);
  const refs = attachmentRefs(prepared);
  assert.equal(refs.length, 1);
  assert.equal("data" in refs[0]!, false);
  assert.equal(refs[0]!.name, "one.png");
});
