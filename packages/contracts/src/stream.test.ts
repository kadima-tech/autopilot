import assert from "node:assert/strict";
import test from "node:test";
import { readBridgedMessage } from "./stream";

test("a stored chat row travels as a pointer to its seq", () => {
  assert.deepEqual(readBridgedMessage('{"kind":"chat","seq":42}'), { kind: "chat-row", seq: 42 });
  assert.equal(readBridgedMessage('{"kind":"chat","seq":0}'), null);
  assert.equal(readBridgedMessage('{"kind":"chat","seq":"42"}'), null);
});

test("a chat hint and the refresh hints pass as they are", () => {
  assert.deepEqual(readBridgedMessage('{"kind":"chat","surface":"planning","id":"pconv_1"}'), { kind: "chat", surface: "planning", id: "pconv_1" });
  assert.deepEqual(readBridgedMessage('{"kind":"planning","projectId":"p1","conversationId":"c1"}'), {
    kind: "planning",
    projectId: "p1",
    conversationId: "c1",
  });
  assert.deepEqual(readBridgedMessage('{"kind":"projects"}'), { kind: "projects" });
  assert.deepEqual(readBridgedMessage('{"kind":"ticket-access","projectId":"p1"}'), { kind: "ticket-access", projectId: "p1" });
  assert.equal(readBridgedMessage('{"kind":"ticket-access","projectId":""}'), null);
});

test("anything else is not published", () => {
  for (const payload of ["not json", "[]", "null", '{"kind":"event","seq":1}', '{"kind":"workstream"}', '{"kind":"chat"}', "{}"]) {
    assert.equal(readBridgedMessage(payload), null, payload);
  }
});
