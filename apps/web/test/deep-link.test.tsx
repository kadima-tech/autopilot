import assert from "node:assert/strict";
import test from "node:test";
import { parseDeepLink, withoutDeepLink } from "../src/lib/deepLink";

test("a deep link names a known screen, a workstream and a project", () => {
  assert.deepEqual(parseDeepLink("?screen=planning&project=p_1"), {
    screen: "planning",
    workstreamId: undefined,
    projectId: "p_1",
  });
  assert.deepEqual(parseDeepLink("?workstream=ws_9"), {
    screen: undefined,
    workstreamId: "ws_9",
    projectId: undefined,
  });
});

test("unknown screens and empty queries are not deep links", () => {
  assert.equal(parseDeepLink(""), null);
  assert.equal(parseDeepLink("?screen=settings"), null);
  assert.equal(parseDeepLink("?other=1"), null);
});

test("only the deep-link parameters are dropped from the URL", () => {
  assert.equal(
    withoutDeepLink("http://127.0.0.1:5180/?screen=projects&project=p_1&keep=1#x"),
    "/?keep=1#x",
  );
  assert.equal(withoutDeepLink("http://127.0.0.1:5180/?workstream=ws_1"), "/");
});
