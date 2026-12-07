import assert from "node:assert/strict";
import test from "node:test";
import { chatPointer, eventPointer, noteCapturePointer, wholeMessage, workstreamPointer } from "./stream";

// The Rust server reads these shapes (`read_bridged_message` in crates/contracts/src/stream.rs).
test("the pointers the plugin host sends name the rows and views the server reads back", () => {
  assert.deepEqual(chatPointer(42), { kind: "chat", seq: 42 });
  assert.deepEqual(eventPointer(7), { kind: "event", seq: 7 });
  assert.deepEqual(workstreamPointer("ws_1"), { kind: "workstream", workstreamId: "ws_1" });
  assert.deepEqual(noteCapturePointer("ncap_1"), { kind: "note-capture", captureId: "ncap_1" });
});

test("a whole client message travels inside `message`", () => {
  const message = { kind: "workstream", workstream: { id: "ws_1" } };
  assert.deepEqual(wholeMessage(message), { kind: "message", message });
});
