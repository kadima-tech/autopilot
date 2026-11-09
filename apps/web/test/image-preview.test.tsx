import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { StoredEvent } from "@autopilot/contracts";
import { TimelineRow } from "../src/components/DetailPane";
import { ImageGallery } from "../src/components/ImageGallery";
import {
  ImagePreview,
  nextImageIndex,
  previousImageIndex,
} from "../src/components/ImagePreview";

const images = [
  { id: "att_before", name: "before.png", mimeType: "image/png", size: 100, caption: "before" },
  { id: "att_after", name: "after.png", mimeType: "image/png", size: 120, caption: "after" },
];

const noop = () => undefined;

test("a gallery thumbnail opens the in-app viewer instead of a new tab", () => {
  const html = renderToStaticMarkup(createElement(ImageGallery, { images, compact: true }));

  assert.match(html, /image-gallery-open/);
  assert.match(html, /\/api\/attachments\/att_before/);
  assert.equal(html.includes('target="_blank"'), false);
  assert.equal(html.includes('role="dialog"'), false, "the viewer stays closed until a thumbnail is clicked");
});

test("an attachment on a message opens the in-app viewer instead of a new tab", () => {
  const message: StoredEvent = {
    seq: 1,
    workstreamId: "ws_1",
    runId: null,
    type: "user.message",
    payload: {
      text: "See the attached screenshot.",
      attachments: [{ id: "att_message", name: "message.png", mimeType: "image/png", size: 100 }],
    },
    actorId: "user",
    createdAt: "2026-11-08T15:43:45.000Z",
  };
  const html = renderToStaticMarkup(createElement(TimelineRow, { event: message }));

  assert.match(html, /event-attachment-open/);
  assert.match(html, /\/api\/attachments\/att_message/);
  assert.equal(html.includes('target="_blank"'), false);
});

test("a Conductor attachment mention renders as an inline image instead of raw notation", () => {
  const message: StoredEvent = {
    seq: 1,
    workstreamId: "ws_1",
    runId: null,
    type: "user.message",
    payload: {
      text: "Why is @⟦shot.png⟧(attachment:att_shot) broken?",
      attachments: [{ id: "att_shot", name: "shot.png", mimeType: "image/png", size: 100 }],
    },
    actorId: "user",
    createdAt: "2026-11-08T15:43:45.000Z",
  };
  const html = renderToStaticMarkup(createElement(TimelineRow, { event: message }));

  assert.match(html, /attachment-mention/);
  assert.match(html, /\/api\/attachments\/att_shot/);
  assert.equal(html.includes("attachment:att_shot"), false, "the raw id should not be visible");
  assert.equal(html.includes("event-attachments"), false, "the referenced image is shown once, inline");
});

test("a mention whose image is gone still renders its filename", () => {
  const message: StoredEvent = {
    seq: 1,
    workstreamId: "ws_1",
    runId: null,
    type: "user.message",
    payload: { text: "What about @⟦gone.png⟧(attachment:att_gone)?", attachments: [] },
    actorId: "user",
    createdAt: "2026-11-08T15:43:45.000Z",
  };
  const html = renderToStaticMarkup(createElement(TimelineRow, { event: message }));

  assert.match(html, /attachment-mention missing/);
  assert.match(html, /gone\.png/);
  assert.equal(html.includes("attachment:att_gone"), false);
});

test("the viewer shows the chosen image with previous and next controls", () => {
  const html = renderToStaticMarkup(
    createElement(ImagePreview, { images, index: 1, onClose: noop, onIndexChange: noop }),
  );

  assert.match(html, /role="dialog"/);
  assert.match(html, /aria-modal="true"/);
  assert.match(html, /Image preview: after/);
  assert.match(html, /\/api\/attachments\/att_after/);
  assert.match(html, /aria-label="Previous image"/);
  assert.match(html, /aria-label="Next image"/);
  assert.match(html, /2 \/ 2/);
});

test("a single-image viewer has nothing to page through", () => {
  const html = renderToStaticMarkup(
    createElement(ImagePreview, { images: [images[0]!], index: 0, onClose: noop, onIndexChange: noop }),
  );

  assert.equal(html.includes("Previous image"), false);
  assert.equal(html.includes("Next image"), false);
  assert.match(html, /1 \/ 1/);
});

test("a closed viewer renders nothing", () => {
  const html = renderToStaticMarkup(
    createElement(ImagePreview, { images, index: null, onClose: noop, onIndexChange: noop }),
  );

  assert.equal(html, "");
});

test("previous and next wrap around the gallery", () => {
  assert.equal(nextImageIndex(0, 3), 1);
  assert.equal(nextImageIndex(2, 3), 0);
  assert.equal(previousImageIndex(0, 3), 2);
  assert.equal(previousImageIndex(2, 3), 1);
  assert.equal(nextImageIndex(0, 0), 0);
  assert.equal(previousImageIndex(0, 0), 0);
});
