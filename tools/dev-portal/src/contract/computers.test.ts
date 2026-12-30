import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import test from "node:test";
import { setTimeout } from "node:timers/promises";
import { contract } from "./harness";
import { connectWorker } from "./worker";

test("computers, harnesses and accounts routes answer as documented", async (t) => {
  const api = await contract(t, ["computers"]);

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

  const listed = await api.call("get", "/api/devices");
  assert.equal(listed.status, 200);
  assert.equal(listed.body.devices[0].id, id);
  const compared = await api.call("get", "/api/devices", { query: { needs: "macos,xcode>=16" } });
  assert.equal(compared.status, 200);
  assert.deepEqual(compared.body.matches, [{ deviceId: id, missing: ["it has no known system", "it has no Xcode"] }]);
  assert.equal((await api.call("get", "/api/devices", { query: { needs: "Not A Need" } })).status, 400);
  const declare = (body: unknown, device = id) => api.call("post", "/api/devices/{id}/facts", { params: { id: device }, body });
  const declared = await declare({ key: "access.gcloud", value: "my-project" });
  assert.equal(declared.status, 200);
  assert.deepEqual(declared.body.devices[0].facts.map((fact: { key: string; source: string }) => [fact.key, fact.source]), [["access.gcloud", "declared"]]);
  assert.equal((await declare({ key: "Not A Key" })).status, 400);
  assert.equal((await declare({ key: "net.vpn" }, "rt_nope")).status, 404);
  const retract = () => api.call("delete", "/api/devices/{id}/facts/{key}", { params: { id, key: "access.gcloud" } });
  assert.equal((await retract()).status, 200);
  assert.equal((await retract()).status, 404);
  const worker = await connectWorker(t, api, { capabilities: { adapters: ["scripted"], models: ["scripted/deterministic"], protocol: 2 }, approve: false });
  assert.equal((await declare({ key: "os", value: "macos" })).status, 409);
  assert.equal((await runtime("approve")).status, 200);
  worker.send({
    type: "phones.report",
    phones: [{ hardwareId: "SERIAL1", platform: "android", physical: true, name: "Pixel 9a", attention: null, facts: [{ key: "os.version", value: "17" }] }],
  });
  const phones = async () => (await api.call("get", "/api/devices")).body.devices[0].attached;
  for (let tries = 0; (await phones()).length === 0 && tries < 100; tries += 1) await setTimeout(100);
  const [phone] = await phones();
  assert.equal(phone.allowed, "ask");
  const permit = (phoneId: string, allowed: string) => api.call("post", "/api/attached-devices/{id}/permission", { params: { id: phoneId }, body: { allowed } });
  assert.equal((await permit(phone.id, "yes")).body.devices[0].attached[0].allowed, "yes");
  assert.equal((await permit(phone.id, "perhaps")).status, 400);
  assert.equal((await permit("phone_nope", "yes")).status, 404);

  const reset = async (phoneId: string) => (await api.call("post", "/api/attached-devices/{id}/reset", { params: { id: phoneId } })).status;
  assert.deepEqual([await reset(phone.id), await reset("phone_nope")], [400, 404]);
  const template = { platform: "ios", name: "iPhone 17 simulator", facts: [{ key: "os.version", value: "27.0" }] };
  const report = (made: Array<Record<string, unknown>>) => worker.send({ type: "phones.report", phones: made, makes: [template] });
  const orders = () => worker.messages.filter((message) => message.type === "phones.holds").at(-1);
  report([]);
  const tapping: string = (await api.run("task.create", { projectId: "proj_notes", title: "Tap it" })).runId;
  const lease = await worker.lease((lease) => lease.runId === tapping, "the run that wants a simulator");
  const tool = (name: string, args: Record<string, unknown>) =>
    api.call("post", "/api/mcp", { body: { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }, token: lease.tools!.token });
  const attaching = tool("attach_device", { needs: "ios" });
  const { name } = await worker.waitFor(() => orders()?.made[0], "the order to make a simulator");
  const simulator = async () => (await phones()).find((device: { physical: boolean }) => !device.physical);
  assert.equal(await reset((await simulator()).id), 409);
  const made = (access: unknown) => ({ hardwareId: name, platform: "ios", physical: false, name: template.name, attention: null, facts: template.facts, address: "UDID-1", access });
  const access = (state: string) => made({ holdId: orders()!.holds[0].holdId, state, installed: [], updated: [], idleSeconds: 0, rebooting: false, failures: 0, problem: null });
  report([made(null)]);
  await worker.waitFor(() => orders()?.holds[0]?.open || undefined, "the order to open it");
  report([access("open")]);
  assert.equal((await attaching).body.result.structuredContent.status, "attached");
  await tool("detach_device", {});
  await worker.waitFor(() => orders()?.holds[0]?.open === false || undefined, "the order to clean it");
  report([access("cleaned")]);
  await worker.waitFor(() => orders()?.holds.length === 0 || undefined, "the end of the hold");
  assert.equal(await reset((await simulator()).id), 200);

  const templates = await api.call("get", "/api/device-templates");
  assert.deepEqual(templates.body.templates.map((template: { name: string }) => template.name), ["Linux", "Linux Firecracker", "Linux micro", "macOS", "macOS Xcode"]);
  const save = (body: unknown) => api.call("post", "/api/device-templates", { body });
  const saved = await save({ name: "Android", image: "registry.example.com/team/android:3", facts: ["toolchain.java=21"] });
  assert.equal(saved.status, 200);
  assert.equal((await save({ name: "Android", image: "--privileged" })).status, 400);
  assert.equal((await save({ name: "Android", image: "registry.example.com/team/android:3", driver: "abacus" })).status, 400);
  const drop = async (id: string) => (await api.call("delete", "/api/device-templates/{id}", { params: { id } })).status;
  assert.deepEqual([await drop(saved.body.templates.find((template: { name: string }) => template.name === "Android").id), await drop("template_linux"), await drop("template_nope")], [200, 400, 404]);

  const run: string = (await api.run("task.create", { projectId: "proj_notes", title: "Train it", needs: ["gpu"] })).runId;
  const placement = (jobId: string) => api.call("get", "/api/placements/{jobId}", { params: { jobId } });
  let placed = await placement(run);
  for (let tries = 0; placed.status === 404 && tries < 100; tries += 1) {
    await setTimeout(100);
    placed = await placement(run);
  }
  assert.equal(placed.status, 200);
  assert.match(placed.body.placement.reason, /^Waiting for a computer with CUDA GPU/);
  assert.equal((await placement("run_nope")).status, 404);
  const open = await api.call("get", "/api/placements");
  assert.equal(open.status, 200);
  const waiting = open.body.work.find((work: { runId: string }) => work.runId === run);
  assert.equal(waiting?.waits, true);
  assert.match(waiting.placement.reason, /^Waiting for a computer with CUDA GPU/);

  assert.equal((await runtime("reject")).status, 200);
  assert.equal((await runtime("remove")).status, 200);
  for (const action of ["approve", "limit", "reject", "remove"]) {
    assert.equal((await runtime(action, { id: "rt_nope" })).status, 404, `${action} of an unknown runtime`);
  }

  const registered = await api.run("device.register", { name: "Laptop", host: "laptop.local", os: "macos", arch: "arm64", publicKey: randomBytes(32).toString("base64url") });
  const deviceId: string = registered.device.id;
  const devices = await api.call("get", "/api/client-devices");
  assert.equal(devices.status, 200);
  assert.equal(devices.body.devices.length, 1);
  for (const action of ["approve", "reject", "remove"]) {
    const answer = await api.call("post", `/api/client-devices/{id}/${action}`, { params: { id: deviceId } });
    assert.equal(answer.status, 200, action);
    assert.equal((await api.call("post", `/api/client-devices/{id}/${action}`, { params: { id: "cdev_nope" } })).status, 404, `${action} of an unknown device`);
  }

  await api.run("harness.profile.create", { harnessId: "opencode", name: "Work" });
  const accounts = await api.call("get", "/api/accounts");
  assert.equal(accounts.status, 200);
  assert.equal(accounts.body.accounts[0].status, "no_credential");
  assert.equal((await api.call("get", "/api/harnesses")).status, 200);
  assert.equal((await api.call("get", "/api/providers")).status, 200);
  assert.equal((await api.call("get", "/api/providers", { query: { refresh: "1" } })).status, 200);
  assert.equal((await api.call("get", "/api/forges/repository-owners")).status, 200);

  api.done();
});
