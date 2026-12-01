/**
 * Every route behind the operator token answers 401 as documented when the
 * token is required and the request carries none. The reference adds that
 * response to each such route (`x-from-code`), and this test is what holds
 * all of them to it.
 */
import assert from "node:assert/strict";
import test from "node:test";
import { resolve } from "../openapi";
import { reference, startApi } from "./harness";

test("every operator route refuses a request without the operator token, as documented", async (t) => {
  const { bundle, validator } = reference();
  const api = await startApi({ AUTOPILOT_API_TOKEN: "contract-test-operator-token-0123456789" });
  t.after(() => api.stop());
  const operator = bundle.operations.filter((ref) => ref.operation.responses?.["401"]?.["x-from-code"]);
  assert.ok(operator.length > 100, `only ${operator.length} operator routes found`);
  const unauthorized = resolve(bundle.spec, { $ref: "#/components/responses/Unauthorized" });
  const schema = unauthorized.content["application/json"].schema;
  const failures: string[] = [];
  for (const ref of operator) {
    const url = ref.path.replace(/\{[^}]+\}/g, "x");
    const response = await fetch(`${api.base}${url}`, { method: ref.method.toUpperCase() });
    const body = await response.json().catch(() => null);
    const errors = response.status === 401 ? validator.check(schema, body) : [];
    if (response.status !== 401) failures.push(`${ref.method.toUpperCase()} ${ref.path}: ${response.status}`);
    else if (response.headers.get("x-autopilot-auth") !== "required") failures.push(`${ref.method.toUpperCase()} ${ref.path}: no x-autopilot-auth header`);
    else if (errors.length) failures.push(`${ref.method.toUpperCase()} ${ref.path}: ${errors.join("; ")}`);
  }
  assert.deepEqual(failures, []);
});
