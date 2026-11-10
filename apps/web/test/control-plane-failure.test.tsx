import assert from "node:assert/strict";
import test from "node:test";
import { controlPlaneFailure } from "../src/lib/api";

/**
 * A dead or restarting control plane must say so.
 *
 * Before this, a request that produced no usable answer surfaced whatever the
 * browser's JSON parser said — WebKit's "The string did not match the expected
 * pattern." — which reads like a schema bug instead of "the server is gone".
 */
test("an unreachable control plane says it is not responding", () => {
  const message = controlPlaneFailure({ unreachable: true });

  assert.match(message, /not responding/i);
  assert.match(message, /restarting|reconnecting/i);
  assert.doesNotMatch(message, /expected pattern|invalid response/i);
});

test("a 5xx names the status and points at the terminal", () => {
  const message = controlPlaneFailure({ status: 502 });

  assert.match(message, /HTTP 502/);
  assert.match(message, /terminal/i);
});

test("an unreadable body never becomes a parser message", () => {
  const message = controlPlaneFailure({ status: 200 });

  assert.match(message, /could not read/i);
  assert.doesNotMatch(message, /JSON|pattern|invalid/i);
});

test("the default case is still a sentence a person can act on", () => {
  assert.match(controlPlaneFailure(), /control plane/i);
});
