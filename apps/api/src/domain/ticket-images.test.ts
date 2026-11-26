import assert from "node:assert/strict";
import test from "node:test";
import { MAX_ATTACHMENTS } from "@autopilot/contracts";
import { prepareAttachments } from "./attachments";
import {
  downloadTicketImage,
  downloadTicketImages,
  ticketImageReferences,
  withTicketImages,
  type TicketImageFetch,
} from "./ticket-images";

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII=",
  "base64",
);

function respond(bytes: Buffer, status = 200): Awaited<ReturnType<TicketImageFetch>> {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: () => null },
    arrayBuffer: async () => bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer,
  };
}

test("markdown and HTML images are found in order, without duplicates or non-http links", () => {
  const body = [
    "### Screenshot",
    "![Screenshot of the reported screen](https://github.com/acme/web/blob/abc123/screenshots/a.png?raw=true)",
    '<img width="400" alt="Second &amp; last" src="https://github.com/user-attachments/assets/1234">',
    "![dup](https://github.com/acme/web/blob/abc123/screenshots/a.png?raw=true)",
    "![local](./relative.png) ![data](data:image/png;base64,AAAA)",
    '![titled](<https://example.com/b.png> "A title")',
  ].join("\n");
  assert.deepEqual(ticketImageReferences(body), [
    { url: "https://github.com/acme/web/blob/abc123/screenshots/a.png?raw=true", name: "Screenshot of the reported screen" },
    { url: "https://github.com/user-attachments/assets/1234", name: "Second & last" },
    { url: "https://example.com/b.png", name: "titled" },
  ]);
  assert.deepEqual(ticketImageReferences(null), []);
});

test("an image without alt text is named after its file", () => {
  assert.deepEqual(ticketImageReferences("![](https://uploads.linear.app/x/y/shot%201.png)"), [
    { url: "https://uploads.linear.app/x/y/shot%201.png", name: "shot 1.png" },
  ]);
});

test("a download is typed from its bytes and sends the tracker's headers", async () => {
  let seen: Record<string, string> | undefined;
  const fetchImpl: TicketImageFetch = async (_url, init) => {
    seen = init?.headers;
    return respond(PNG);
  };
  const image = await downloadTicketImage(fetchImpl, { url: "https://x/a", name: "Shot", headers: { authorization: "Bearer t" } });
  assert.deepEqual(image, { name: "Shot", mimeType: "image/png", data: PNG.toString("base64") });
  assert.equal(seen?.authorization, "Bearer t");
});

test("a failed, non-image or unreachable download is skipped, not an error", async () => {
  assert.equal(await downloadTicketImage(async () => respond(PNG, 404), { url: "https://x/a", name: "a" }), null);
  assert.equal(await downloadTicketImage(async () => respond(Buffer.from("<svg/>")), { url: "https://x/a", name: "a" }), null);
  assert.equal(
    await downloadTicketImage(async () => {
      throw new Error("offline");
    }, { url: "https://x/a", name: "a" }),
    null,
  );
});

test("only URLs the tracker accepts are downloaded", async () => {
  const fetched: string[] = [];
  const images = await downloadTicketImages(
    "![a](https://ok.example/a.png) ![b](https://other.example/b.png)",
    async (url) => {
      fetched.push(url);
      return respond(PNG);
    },
    (url) => (url.startsWith("https://ok.example/") ? { url, headers: {} } : null),
  );
  assert.deepEqual(fetched, ["https://ok.example/a.png"]);
  assert.equal(images.length, 1);
});

test("ticket images follow the user's attachments and never exceed the attachment count", () => {
  const image = { name: "ticket", mimeType: "image/png", data: PNG.toString("base64") };
  const user = Array.from({ length: MAX_ATTACHMENTS - 1 }, (_, index) => ({
    name: `user-${index}`,
    mimeType: "image/png",
    data: `data:image/png;base64,${PNG.toString("base64")}`,
  }));
  const merged = withTicketImages(user, [image, { ...image, name: "overflow" }]);
  assert.equal(merged.length, MAX_ATTACHMENTS);
  const prepared = prepareAttachments(merged);
  assert.equal(prepared.at(-1)?.name, "ticket");
});

test("a ticket image already attached under its name is not added again", () => {
  const image = { name: "ticket", mimeType: "image/png", data: PNG.toString("base64") };
  const carried = [{ ...image, data: `data:image/png;base64,${image.data}` }];
  assert.deepEqual(
    withTicketImages(carried, [image, { ...image, name: "other" }]).map((raw) => (raw as { name: string }).name),
    ["ticket", "other"],
  );
});
