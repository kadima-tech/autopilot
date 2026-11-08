import assert from "node:assert/strict";
import test from "node:test";
import { parseEvent } from "@autopilot/contracts";
import { imagesFromEvents } from "./run-images";

const base = { name: "screenshot.png", mimeType: "image/png", size: 1234 };

test("images are collected in capture order with their captions", () => {
  const images = imagesFromEvents([
    { type: "agent.image", payload: { image: { ...base, id: "att_before", caption: "before" } } },
    { type: "tool.call", payload: { name: "playwright" } },
    { type: "agent.image", payload: { image: { ...base, id: "att_after", caption: "after" } } },
  ]);

  assert.deepEqual(
    images.map((image) => [image.id, image.caption]),
    [
      ["att_before", "before"],
      ["att_after", "after"],
    ],
  );
});

test("a duplicate image id is only shown once", () => {
  const images = imagesFromEvents([
    { type: "agent.image", payload: { image: { ...base, id: "att_one", caption: "first" } } },
    { type: "agent.image", payload: { image: { ...base, id: "att_one", caption: "again" } } },
  ]);

  assert.equal(images.length, 1);
  assert.equal(images[0]?.caption, "first");
});

test("malformed references are dropped instead of breaking the completed task", () => {
  const images = imagesFromEvents([
    { type: "agent.image", payload: { image: { id: "att_no_mime", name: "x", size: 1 } } },
    { type: "agent.image", payload: { image: null } },
    { type: "agent.image", payload: {} },
    { type: "agent.image", payload: { image: { ...base, id: "att_good", caption: "" } } },
  ]);

  assert.deepEqual(
    images.map((image) => image.id),
    ["att_good"],
  );
});

test("a payload that arrives as a JSON string is still read", () => {
  const images = imagesFromEvents([
    {
      type: "agent.image",
      payload: JSON.stringify({ image: { ...base, id: "att_string", caption: "from json" } }),
    },
  ]);

  assert.equal(images[0]?.id, "att_string");
  assert.equal(images[0]?.caption, "from json");
});

test("a missing caption parses as an empty one, not an undefined field", () => {
  const images = imagesFromEvents([{ type: "agent.image", payload: { image: { ...base, id: "att_bare" } } }]);

  assert.equal(images[0]?.caption, "");
});

test("the agent.image event is part of the contract and defaults its source", () => {
  const event = parseEvent({
    type: "agent.image",
    payload: { runId: "run_1", image: { ...base, id: "att_event" } },
  });

  assert.equal(event.type, "agent.image");
  if (event.type !== "agent.image") return;
  assert.equal(event.payload.image.caption, "");
  assert.equal(event.payload.source, "agent");
});

test("an older run.completed event without images still parses", () => {
  const event = parseEvent({ type: "run.completed", payload: { runId: "run_1", summary: "done" } });

  assert.equal(event.type, "run.completed");
  if (event.type !== "run.completed") return;
  assert.deepEqual(event.payload.images, []);
});
