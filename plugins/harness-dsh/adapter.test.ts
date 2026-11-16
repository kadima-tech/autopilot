import assert from "node:assert/strict";
import test from "node:test";
import { dshRoute } from "./adapter";

test("an account's stored key always takes the key route, whatever the saved route says", () => {
  // A new account's settings start at the route field's default, the account route.
  assert.equal(dshRoute("deepseek-account", true, true), "deepseek-official");
  assert.equal(dshRoute(undefined, true, true), "deepseek-official");
});

test("without a stored key the saved route decides, and an unset one follows the machine", () => {
  assert.equal(dshRoute("deepseek-account", false, true), "deepseek-account");
  assert.equal(dshRoute("deepseek-official", false, false), "deepseek-official");
  assert.equal(dshRoute(undefined, false, true), "deepseek-official");
  assert.equal(dshRoute(undefined, false, false), "deepseek-account");
});
