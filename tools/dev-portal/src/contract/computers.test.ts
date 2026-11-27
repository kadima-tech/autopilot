// The computers area (docs/api/computers.yaml) against the running API.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import test from "node:test";
import { contract } from "./harness";

test("computers, harnesses and accounts routes answer as documented", async (t) => {
  const api = await contract(t, ["computers"]);
  // Commands set state up. They are sent raw: what they answer is the core area's to document, not this one's.
  const command = async (type: string, payload: unknown) => {
    const response = await fetch(`${api.api.base}/api/commands`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ type, payload }) });
    const body = await response.json();
    assert.equal(body.ok, true, `${type}: ${body.error}`);
    return body.result;
  };

  // Runtimes: the seeded local one.
  const runtimes = await api.call("get", "/api/runtimes");
  assert.equal(runtimes.status, 200);
  const id: string = runtimes.body.runtimes[0].id;
  const runtime = (action: string, options: { id?: string; body?: unknown } = {}) =>
    api.call("post", `/api/runtimes/{id}/${action}`, { params: { id: options.id ?? id }, body: options.body });
  assert.equal((await runtime("approve")).status, 200);
  const limited = await runtime("limit", { body: { maxConcurrent: 2 } });
  assert.equal(limited.status, 200);
  assert.equal(limited.body.runtimes[0].maxConcurrentSetting, 2);
  assert.equal((await runtime("limit", { body: { maxConcurrent: null } })).status, 200);
  assert.equal((await runtime("limit")).status, 200);
  assert.equal((await runtime("limit", { body: { maxConcurrent: 0 } })).status, 400);
  assert.equal((await runtime("limit", { body: { maxConcurrent: 1.5 } })).status, 400);
  assert.equal((await runtime("reject")).status, 200);
  assert.equal((await runtime("remove")).status, 200);
  for (const action of ["approve", "limit", "reject", "remove"]) {
    assert.equal((await runtime(action, { id: "rt_nope" })).status, 404, `${action} of an unknown runtime`);
  }

  // Client devices register with a public key.
  const registered = await command("device.register", { name: "Laptop", host: "laptop.local", os: "macos", arch: "arm64", publicKey: randomBytes(32).toString("base64url") });
  const deviceId: string = registered.device.id;
  const devices = await api.call("get", "/api/client-devices");
  assert.equal(devices.status, 200);
  assert.equal(devices.body.devices.length, 1);
  for (const action of ["approve", "reject", "remove"]) {
    const answer = await api.call("post", `/api/client-devices/{id}/${action}`, { params: { id: deviceId } });
    assert.equal(answer.status, 200, action);
    assert.equal((await api.call("post", `/api/client-devices/{id}/${action}`, { params: { id: "cdev_nope" } })).status, 404, `${action} of an unknown device`);
  }

  // Harnesses, accounts and forges.
  await command("harness.profile.create", { harnessId: "opencode", name: "Work" });
  const accounts = await api.call("get", "/api/accounts");
  assert.equal(accounts.status, 200);
  assert.equal(accounts.body.accounts[0].status, "no_credential");
  assert.equal((await api.call("get", "/api/harnesses")).status, 200);
  assert.equal((await api.call("get", "/api/providers")).status, 200);
  assert.equal((await api.call("get", "/api/providers", { query: { refresh: "1" } })).status, 200);
  assert.equal((await api.call("get", "/api/forges/repository-owners")).status, 200);

  api.done();
});
