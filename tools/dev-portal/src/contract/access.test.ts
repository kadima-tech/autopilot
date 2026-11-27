// The credentials, access and investigations area (docs/api/access.yaml) against the running API.
import assert from "node:assert/strict";
import { generateKeyPairSync, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runtimeFingerprint } from "@autopilot/contracts";
import { contract } from "./harness";

const base64url = (bytes: number) => randomBytes(bytes).toString("base64url");
const ciphertext = () => ({ v: 1, alg: "xchacha20poly1305-ietf", nonce: base64url(24), ciphertext: base64url(40) });
const until = async (done: () => boolean, what: string) => {
  const deadline = Date.now() + 15_000;
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
};

test("Credentials, access and investigation routes answer as documented", async (t) => {
  const api = await contract(t, ["access"], { AUTOPILOT_BROKER_SECRET_KEY: base64url(32) });

  // Setup goes through routes of other areas, sent raw so only this area's answers are held to the reference.
  const raw = async (method: string, path: string, body?: unknown, token?: string) => {
    const headers: Record<string, string> = body === undefined ? {} : { "content-type": "application/json" };
    if (token) headers.authorization = `Bearer ${token}`;
    const response = await fetch(`${api.api.base}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
    const answer = await response.json();
    assert.equal(response.status, 200, `${method} ${path}: ${JSON.stringify(answer)}`);
    return answer;
  };
  const command = (type: string, payload: unknown) => raw("POST", "/api/commands", { type, payload });

  // The vault, before and after the app creates it.
  assert.equal((await api.call("get", "/api/vault")).body.vault, null);
  await command("harness.vault.save", {
    recoveryWrap: { v: 1, alg: "hkdf-sha256+xchacha20poly1305-ietf", salt: base64url(16), nonce: base64url(24), ciphertext: base64url(48) },
    recipients: [],
  });
  assert.equal((await api.call("get", "/api/vault")).body.vault.id, "vault_install");

  // The broker: settings, sealing the vault key, and one account through its life.
  assert.equal((await api.call("get", "/api/broker/settings")).body.available, true);
  const envelope = { v: 1, alg: "x25519-xsalsa20-poly1305-sealedbox", ephemeralPublicKey: `x25519:${base64url(32)}`, ciphertext: base64url(80) };
  assert.equal((await api.call("post", "/api/broker/vault-key", { body: { envelope, fingerprint: "bkfp-test" } })).status, 200);
  assert.equal((await api.call("post", "/api/broker/vault-key", { body: { envelope: { v: 1 } } })).status, 400);
  const connected = await api.call("post", "/api/broker/accounts", {
    body: { harnessId: "codex", accountId: "acct-1", displayName: "Work", planType: "plus", ciphertext: ciphertext() },
  });
  assert.equal(connected.status, 200);
  const accountId: string = connected.body.account.id;
  assert.equal((await api.call("post", "/api/broker/accounts", { body: { harnessId: "claude", accountId: "x", ciphertext: ciphertext() } })).status, 400);
  assert.equal((await api.call("get", "/api/broker/settings")).body.vaultKeySealed, true);
  const account = { params: { id: accountId } };
  const unknownAccount = { params: { id: "bracct_missing" } };
  assert.equal((await api.call("post", "/api/broker/accounts/{id}/reconnect", { ...account, body: { ciphertext: ciphertext() } })).status, 200);
  assert.equal((await api.call("post", "/api/broker/accounts/{id}/reconnect", { ...account, body: { ciphertext: "plain" } })).status, 400);
  assert.equal((await api.call("post", "/api/broker/accounts/{id}/reconnect", { ...unknownAccount, body: { ciphertext: ciphertext() } })).status, 404);
  const evidence = await api.call("post", "/api/broker/accounts/{id}/billing-evidence", account);
  assert.equal(evidence.body.account.billingEvidence, "recorded");
  assert.equal((await api.call("post", "/api/broker/accounts/{id}/billing-evidence", unknownAccount)).status, 404);
  assert.equal((await api.call("get", "/api/vault/rotation")).body.brokerAccounts.length, 1);
  assert.equal((await api.call("post", "/api/broker/accounts/{id}/revoke", account)).body.account.status, "revoked");
  assert.equal((await api.call("post", "/api/broker/accounts/{id}/revoke", unknownAccount)).status, 404);

  // Grants and investigation targets are proposed by an agent in a run, so a
  // stand-in worker connects, is approved, and takes a run's lease for its token.
  const { publicKey } = generateKeyPairSync("x25519");
  const spki = publicKey.export({ type: "spki", format: "der" });
  const key = `x25519:${spki.subarray(spki.length - 32).toString("base64url")}`;
  const received: any[] = [];
  const socket = new WebSocket(`${api.api.base.replace("http", "ws")}/api/worker`);
  t.after(() => socket.close());
  socket.onmessage = (event) => received.push(JSON.parse(String(event.data)));
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = reject;
  });
  const hello = {
    type: "hello",
    runtimeId: "rt_local",
    token: "dev-local-token",
    name: "local",
    host: "localhost",
    os: "linux",
    arch: "x64",
    publicKey: key,
    fingerprint: runtimeFingerprint(key),
    capabilities: { adapters: ["scripted"], models: ["scripted/deterministic"], cwdWorktrees: true, protocol: 2, investigate: true },
  };
  socket.send(JSON.stringify(hello));
  await until(() => received.some((message) => message.type === "hello.ok"), "the hello");
  await raw("POST", "/api/runtimes/rt_local/approve");
  received.length = 0;
  socket.send(JSON.stringify(hello));
  await until(() => received.some((message) => message.type === "hello.ok" && message.approval?.state === "approved"), "the approved hello");
  const probe = received.find((message) => message.type === "hello.ok").workspaceProbe as string;
  socket.send(JSON.stringify({ type: "workspace.probe", installId: readFileSync(probe, "utf8").trim() }));
  await command("task.create", { projectId: "proj_notes", title: "Look into the staging errors", adapter: "scripted" });
  await until(() => received.some((message) => message.type === "lease"), "a lease");
  const runToken: string = received.find((message) => message.type === "lease").tools.token;
  const tool = async (path: string, body: unknown) => (await raw("POST", `/api/agent/tools/${path}`, body, runToken)).result;

  // Access grants: proposed, identity approved, set up, revoked.
  const proposed = await tool("access/propose", {
    environment: "Notes / Staging",
    kind: "cloud project",
    identity: "autopilot-reader",
    setupMode: "manual",
    steps: [{ owner: "Repository maintainer", text: "Grant the role" }],
  });
  const grantId: string = proposed.grant.id;
  const grant = { params: { id: grantId } };
  const unknownGrant = { params: { id: "gnt_missing" } };
  assert.equal((await api.call("get", "/api/access-inventory")).body.grants[0].pendingApprovalId, proposed.approvalId);
  assert.equal((await api.call("post", "/api/access-grants/{id}/credential", { ...grant, body: { ciphertext: ciphertext() } })).status, 400, "identity not approved yet");
  await command("approval.resolve", { approvalId: proposed.approvalId, decision: "approved" });
  assert.equal((await api.call("get", "/api/access-grants", { query: { projectId: "proj_notes" } })).body.grants[0].state, "setup_pending");
  assert.equal((await api.call("get", "/api/access-grants")).status, 400);
  const step = (stepId: string, id = grantId) => api.call("post", "/api/access-grants/{id}/steps/{stepId}/complete", { params: { id, stepId } });
  assert.equal((await step("step_1")).status, 200);
  assert.equal((await step("credential")).status, 400);
  assert.equal((await step("step_1", "gnt_missing")).status, 400);
  assert.equal((await api.call("post", "/api/access-grants/{id}/credential", { ...grant, body: { ciphertext: ciphertext() } })).body.grant.state, "ready");
  assert.equal((await api.call("post", "/api/access-grants/{id}/credential", { ...unknownGrant, body: { ciphertext: ciphertext() } })).status, 400);
  assert.equal((await api.call("get", "/api/vault/rotation")).body.accessGrants.length, 1);
  assert.equal((await api.call("post", "/api/access-grants/{id}/revoke", grant)).body.grant.state, "revoked");
  assert.equal((await api.call("post", "/api/access-grants/{id}/revoke", unknownGrant)).status, 404);
  assert.equal((await api.call("get", "/api/vault/settings")).status, 200);

  // Investigation settings: mode and rules.
  assert.equal((await api.call("post", "/api/investigations/mode", { body: { projectId: "proj_notes", mode: "bypass" } })).status, 200);
  assert.equal((await api.call("post", "/api/investigations/mode", { body: { projectId: "proj_notes", mode: "always" } })).status, 400);
  const rule = await api.call("post", "/api/investigations/rules", { body: { level: "user", behavior: "allow", pattern: "Run(git status)" } });
  assert.equal(rule.status, 200);
  assert.equal((await api.call("post", "/api/investigations/rules", { body: { level: "project", behavior: "allow", pattern: "Run(git status)" } })).status, 400);
  const ruleId = { params: { id: rule.body.id } };
  assert.equal((await api.call("post", "/api/investigations/rules/{id}", { ...ruleId, body: { reach: "project" } })).status, 200);
  assert.equal((await api.call("post", "/api/investigations/rules/{id}", { ...ruleId, body: { reach: "computer" } })).status, 400);
  assert.equal((await api.call("post", "/api/investigations/rules/{id}/revoke", ruleId)).status, 200);
  assert.equal((await api.call("post", "/api/investigations/rules/{id}/revoke", ruleId)).status, 400);

  // Investigation targets and watches: the agent asks for a computer and the user approves it.
  const requested = await tool("investigate/request", { kind: "computer", name: "Dev box", scope: "Read the logs", logs: ["/tmp/app.log"] });
  await command("approval.resolve", { approvalId: requested.approvalId, decision: "approved", reach: "computer" });
  const overview = await api.call("get", "/api/investigations");
  assert.equal(overview.body.targets[0].state, "approved");
  const watch = await tool("investigate/watch", { target: requested.targetId, path: "/tmp/app.log", seconds: 60 });
  const stopped = await api.call("post", "/api/investigations/watches/{id}/stop", { params: { id: watch.watchId } });
  assert.equal(stopped.body.state, "stopped");
  assert.equal((await api.call("post", "/api/investigations/watches/{id}/stop", { params: { id: "iwt_missing" } })).status, 400);
  const target = { params: { id: requested.targetId } };
  assert.equal((await api.call("post", "/api/investigations/targets/{id}", { ...target, body: { reach: "project" } })).status, 200);
  assert.equal((await api.call("post", "/api/investigations/targets/{id}", { ...target, body: { reach: "everywhere" } })).status, 400);
  assert.equal((await api.call("post", "/api/investigations/targets/{id}/revoke", target)).status, 200);
  assert.equal((await api.call("post", "/api/investigations/targets/{id}/revoke", { params: { id: "itg_missing" } })).status, 400);

  api.done();
});
