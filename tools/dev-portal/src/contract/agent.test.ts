// The agent endpoints (docs/api/agent.yaml) against the running API.
//
// These routes take a run's or chat turn's own token, which the control plane
// hands only to a connected, approved worker with a lease. So this test is that
// worker: it connects to `/api/worker` as the seeded runtime, is approved, and
// takes three leases through the API itself: an engineering run on a ticket, a
// PM turn and a voice turn. The PM and voice turns run on a Codex subscription
// account whose token endpoint is a local server here, so the broker's mint can
// be exercised end to end.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { generateKeyPairSync, randomBytes } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { crc32, deflateSync } from "node:zlib";
import {
  createRecoveryKey,
  createVaultKey,
  encryptHarnessCredential,
  runtimeFingerprint,
  sealVaultKeyForRecipient,
  wrapVaultKeyForRecovery,
} from "@autopilot/contracts";
import { contract } from "./harness";

/** An 8x8 RGB gradient: a real image, not the blank frame the image tool refuses. */
function gradientPng(): string {
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
    const length = Buffer.alloc(4);
    length.writeUInt32BE(data.length);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(body));
    return Buffer.concat([length, body, crc]);
  };
  const size = 8;
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header.set([8, 2, 0, 0, 0], 8);
  const rows: number[] = [];
  for (let y = 0; y < size; y += 1) {
    rows.push(0);
    for (let x = 0; x < size; x += 1) rows.push(x * 32, y * 32, (x + y) * 16);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(Buffer.from(rows))),
    chunk("IEND", Buffer.alloc(0)),
  ]).toString("base64");
}

/** A git repository with one commit, to give the project a second repository. */
function tempRepository(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "autopilot-agent-repo-"));
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@localhost", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@localhost" };
  execFileSync("git", ["init", "--quiet", "-b", "main", dir], { env });
  writeFileSync(path.join(dir, "README.md"), "# Billing\n");
  execFileSync("git", ["-C", dir, "add", "-A"], { env });
  execFileSync("git", ["-C", dir, "commit", "--quiet", "-m", "init"], { env });
  return dir;
}

interface Lease {
  type: "lease";
  leaseId: string;
  epoch: number;
  runId: string;
  chat?: { surface: string };
  tools?: { token: string } | null;
  broker?: { token: string };
}

test("agent endpoints answer as documented", async (t) => {
  // A vendor token endpoint for the subscription account: it issues an access
  // token until told to refuse.
  let refuseRefresh = false;
  const vendor = createServer((req, res) => {
    req.resume();
    req.on("end", () => {
      res.writeHead(refuseRefresh ? 400 : 200, { "content-type": "application/json" });
      res.end(JSON.stringify(refuseRefresh ? { error: "invalid_grant" } : { access_token: "at-contract", expires_in: 3600 }));
    });
  });
  await new Promise<void>((resolve) => vendor.listen(0, "127.0.0.1", () => resolve()));
  t.after(() => new Promise<void>((resolve) => vendor.close(() => resolve())));
  const tokenEndpoint = `http://127.0.0.1:${(vendor.address() as { port: number }).port}/oauth/token`;

  const api = await contract(t, ["agent"], { AUTOPILOT_BROKER_SECRET_KEY: randomBytes(32).toString("base64url") });
  const secondRepo = tempRepository();
  t.after(() => rmSync(secondRepo, { recursive: true, force: true }));

  /** A route of another area, used only to set state up; not checked here. */
  const raw = async (method: string, route: string, body?: unknown): Promise<any> => {
    const response = await fetch(`${api.api.base}${route}`, {
      method,
      headers: body === undefined ? {} : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const parsed = await response.json();
    assert.ok(response.ok, `${method} ${route} answered ${response.status}: ${JSON.stringify(parsed)}`);
    return parsed;
  };
  const command = (type: string, payload: unknown) => raw("POST", "/api/commands", { type, payload });

  // ── What needs no lease ────────────────────────────────────────────────
  assert.equal((await api.call("get", "/api/agent/tools")).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools", { body: { tool: "send_email" } })).status, 400);
  assert.equal((await api.call("post", "/api/agent/tools", { body: { title: "No token" } })).status, 401);
  for (const route of ["/api/agent/tools/open-change", "/api/agent/tools/open-pr", "/api/agent/tools/open-pull-request", "/api/agent/tools/pr"]) {
    assert.equal((await api.call("post", route, { body: { title: "No token" } })).status, 401);
  }
  for (const route of ["/api/agent/tools/attach-image", "/api/agent/tools/image", "/api/agent/tools/screenshot"]) {
    assert.equal((await api.call("post", route, { body: { unavailable: "No display" }, token: "not-a-run-token" })).status, 401);
  }
  const candidate = { statement: "The notes API stores notes in memory only.", evidence: "src/store.ts" };
  for (const route of ["/api/agent/tools/memory-candidate", "/api/agent/tools/memory"]) {
    assert.equal((await api.call("post", route, { body: { statement: "short" } })).status, 400, "the body is checked before the token");
    assert.equal((await api.call("post", route, { body: candidate })).status, 401);
  }
  for (const route of [
    "/api/agent/tools/status",
    "/api/agent/tools/discovery",
    "/api/agent/tools/discovery/status",
    "/api/agent/tools/repo-switch",
    "/api/agent/tools/playbook",
    "/api/agent/tools/forge-access",
    "/api/agent/tools/access/propose",
    "/api/agent/tools/access/read",
    "/api/agent/tools/access/write",
    "/api/agent/tools/approval",
  ]) {
    assert.equal((await api.call("post", route, { body: {} })).status, 401, route);
  }
  for (const route of ["status", "authorize", "complete"]) {
    assert.equal((await api.call("post", `/api/agent/tools/access/write/{id}/${route}`, { params: { id: "apv_unknown" }, body: {} })).status, 401);
  }
  assert.equal((await api.call("post", "/api/agent/tools/investigate/{op}", { params: { op: "targets" }, body: {} })).status, 401);
  assert.equal((await api.call("get", "/api/agent/tools/approval/{id}", { params: { id: "apv_unknown" } })).status, 401);
  const searchTool = "autopilot.github.repository.search";
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: searchTool }, body: { input: {} } })).status, 401);
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: "no.such.tool" }, body: {}, token: "any" })).status, 404);
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: searchTool }, body: {}, token: "not-a-run-token" })).status, 401);
  assert.equal((await api.call("post", "/api/planning/tools", { body: { tool: "teleport" } })).status, 400, "the body is checked before the token");
  assert.equal((await api.call("post", "/api/planning/tools", { body: { tool: "context" } })).status, 401);
  assert.equal((await api.call("post", "/api/voice/tools/{key}", { params: { key: "status" }, body: {}, token: "not-a-voice-token" })).status, 401);
  assert.equal((await api.call("post", "/api/broker/mint", { body: { token: "not-a-capability" } })).status, 401);

  // ── Become the worker ──────────────────────────────────────────────────
  // A second repository first, so the engineering run may switch to it.
  await command("project.addRepository", { projectId: "proj_notes", name: "billing", sourcePath: secondRepo });

  const { publicKey } = generateKeyPairSync("x25519");
  const runtimeKey = `x25519:${publicKey.export({ format: "jwk" }).x}`;
  const fingerprint = runtimeFingerprint(runtimeKey)!;
  const leases: Lease[] = [];
  const messages: Array<Record<string, any>> = [];
  const ws = new WebSocket(`${api.api.base.replace("http", "ws")}/api/worker`);
  ws.addEventListener("message", (event) => {
    const message = JSON.parse(String(event.data));
    messages.push(message);
    if (message.type === "lease") leases.push(message);
  });
  await new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve);
    ws.addEventListener("error", reject);
  });
  // Keep every lease alive while the test runs.
  const heartbeat = setInterval(() => {
    for (const lease of leases) {
      ws.send(JSON.stringify({ type: "heartbeat", surface: lease.chat?.surface ?? "workstream", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch }));
    }
  }, 3000);
  t.after(() => {
    clearInterval(heartbeat);
    ws.close();
  });
  const waitFor = async <T>(find: () => T | undefined, what: string): Promise<T> => {
    const deadline = Date.now() + 20_000;
    for (;;) {
      const found = find();
      if (found) return found;
      if (Date.now() > deadline) throw new Error(`Timed out waiting for ${what}:\n${api.api.output().slice(-3000)}`);
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  };
  ws.send(
    JSON.stringify({
      type: "hello",
      runtimeId: "rt_local",
      token: "dev-local-token",
      name: "Contract worker",
      host: "localhost",
      os: "linux",
      arch: "x64",
      publicKey: runtimeKey,
      fingerprint,
      capabilities: { adapters: ["scripted", "codex"], models: [], cwdWorktrees: true, maxConcurrent: 4, protocol: 2, supervisorChat: true, voiceChat: true },
    }),
  );
  const hello = await waitFor(() => messages.find((message) => message.type === "hello.ok"), "hello.ok");
  ws.send(JSON.stringify({ type: "workspace.probe", installId: readFileSync(hello.workspaceProbe, "utf8").trim() }));
  await raw("POST", "/api/runtimes/rt_local/approve", {});

  // The vault, and a Codex subscription account in it.
  const vaultKey = await createVaultKey();
  await command("harness.vault.save", {
    recoveryWrap: await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey()),
    recipients: [{ kind: "runtime", id: "rt_local", fingerprint, envelope: await sealVaultKeyForRecipient(vaultKey, runtimeKey) }],
  });
  const profile = await command("harness.profile.create", { harnessId: "codex", name: "Contract" });
  await raw("POST", "/api/broker/accounts", {
    harnessId: "codex",
    accountId: "acct-contract",
    profileId: profile.result.profile.id,
    ciphertext: await encryptHarnessCredential(vaultKey, "rt-contract"),
    tokenEndpoint,
  });

  // An engineering run on a ticket (so discovery applies), a PM turn and a voice turn.
  const ticket = await command("projectTask.create", { projectId: "proj_notes", title: "Add note tags" });
  const ticketId: string = ticket.result.taskId;
  const started = await command("task.create", { projectId: "proj_notes", title: "Add note tags", adapter: "scripted", projectTaskId: ticketId });
  const conversation = await raw("POST", "/api/projects/proj_notes/planning", {});
  await raw("POST", `/api/planning/conversations/${conversation.conversation.id}/messages`, { text: "What is on the board?", requestId: "contract-1", adapter: "codex" });
  await raw("POST", "/api/voice/messages", { text: "What is going on with everything?", requestKey: "contract-voice-1" });
  const run = await waitFor(() => leases.find((lease) => lease.runId === started.result.runId), "the engineering lease");
  const pm = await waitFor(() => leases.find((lease) => lease.chat?.surface === "planning"), "the PM lease");
  const voice = await waitFor(() => leases.find((lease) => lease.chat?.surface === "supervisor"), "the voice lease");
  const token = run.tools!.token;
  const pmToken = pm.tools!.token;
  const voiceToken = voice.tools!.token;
  const capability = pm.broker!.token;

  // ── The engineering run's tools ────────────────────────────────────────
  assert.equal((await api.call("post", "/api/agent/tools/status", { token })).status, 200);
  const png = gradientPng();
  assert.equal((await api.call("post", "/api/agent/tools/attach-image", { token, body: { name: "after.png", mimeType: "image/png", data: png, caption: "after" } })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/image", { token, body: { data: png } })).status, 200, "the same bytes again are one image");
  assert.equal((await api.call("post", "/api/agent/tools/screenshot", { token, body: { unavailable: "There is no display on this computer." } })).status, 200);
  for (const route of ["/api/agent/tools/attach-image", "/api/agent/tools/image", "/api/agent/tools/screenshot"]) {
    assert.equal((await api.call("post", route, { token, body: { unavailable: " " } })).status, 400);
  }
  assert.equal((await api.call("post", "/api/agent/tools", { token, body: { tool: "screenshot", unavailable: "The app needs a database." } })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools", { token, body: { tool: "open_pull_request", title: "Add note tags" } })).status, 400);
  for (const route of ["/api/agent/tools/open-change", "/api/agent/tools/open-pr", "/api/agent/tools/open-pull-request", "/api/agent/tools/pr"]) {
    assert.equal((await api.call("post", route, { token, body: { title: "Add note tags", body: "Tags on notes." } })).status, 400, "a local repository has no change requests");
  }
  assert.equal((await api.call("post", "/api/agent/tools/memory-candidate", { token, body: candidate })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/memory", { token, body: { ...candidate, tags: ["storage"] } })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/playbook", { token, body: { field: "test", command: "npm test" } })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/playbook", { token, body: { field: "deploy", command: "npm run deploy" } })).status, 400);
  assert.equal((await api.call("post", "/api/agent/tools/repo-switch", { token, body: { repo: "billing", reason: "The ticket is about invoices." } })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/repo-switch", { token, body: { repo: "billing" } })).status, 400, "a run switches once");
  const blocked = await api.call("post", "/api/agent/tools/discovery", {
    token,
    body: { recommendation: "blocked", summary: "The tag store lives in a service I cannot reach.", missingAccess: "The tags service", unrequestable: "It is not deployed anywhere yet." },
  });
  assert.equal(blocked.status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/discovery", { token, body: { recommendation: "proceed" } })).status, 400, "discovery is recorded once");
  assert.equal((await api.call("post", "/api/agent/tools/discovery/status", { token, body: { approvalId: blocked.body.result.approvalId } })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/discovery/status", { token, body: { approvalId: "apv_unknown" } })).status, 400);
  assert.equal((await api.call("post", "/api/agent/tools/investigate/{op}", { params: { op: "targets" }, token, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/investigate/{op}", { params: { op: "teleport" }, token, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/agent/tools/forge-access", { token })).status, 409, "the seeded repository is a local path with no forge credential");

  // Tool approvals.
  const asked = await api.call("post", "/api/agent/tools/approval", { token, body: { tool: "WebFetch", input: { url: "https://example.com/spec" } } });
  assert.equal(asked.status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/approval", { token, body: { input: {} } })).status, 400);
  assert.equal((await api.call("get", "/api/agent/tools/approval/{id}", { params: { id: asked.body.result.approvalId }, token })).status, 200);
  assert.equal((await api.call("get", "/api/agent/tools/approval/{id}", { params: { id: "apv_unknown" }, token })).status, 400);

  // Environment access: propose, approve, store the credential, read, then one write.
  assert.equal((await api.call("post", "/api/agent/tools/access/propose", { token, body: { environment: "Notes / Production" } })).status, 400);
  const proposed = await api.call("post", "/api/agent/tools/access/propose", {
    token,
    body: { environment: "Notes / Production", kind: "a database", identity: "autopilot-reader", setupMode: "manual", steps: [], discovery: "Access is managed by hand." },
  });
  assert.equal(proposed.status, 200);
  const grantId: string = proposed.body.result.grant.id;
  await command("approval.resolve", { approvalId: proposed.body.result.approvalId, decision: "approved" });
  assert.equal((await api.call("post", "/api/agent/tools/access/read", { token, body: { grantId } })).status, 400, "the credential is not stored yet");
  await raw("POST", `/api/access-grants/${grantId}/credential`, { ciphertext: await encryptHarnessCredential(vaultKey, "postgres://reader@db") });
  assert.equal((await api.call("post", "/api/agent/tools/access/read", { token, body: { environment: "Notes / Production" } })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/access/write", { token, body: { grantId } })).status, 400);
  const write = await api.call("post", "/api/agent/tools/access/write", { token, body: { grantId, target: "notes table", operation: "Add a tags column" } });
  assert.equal(write.status, 200);
  const id: string = write.body.result.approvalId;
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/status", { params: { id }, token, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/status", { params: { id: "apv_unknown" }, token, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/authorize", { params: { id }, token, body: {} })).status, 400, "not approved yet");
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/complete", { params: { id }, token, body: { result: "done" } })).status, 400, "not authorized yet");
  await command("approval.resolve", { approvalId: id, decision: "approved" });
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/authorize", { params: { id }, token, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/complete", { params: { id }, token, body: { result: "Added the tags column." } })).status, 200);

  // A plugin tool: granted to the PM, not to an engineering run.
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: searchTool }, token, body: { input: { query: "billing" } } })).status, 403);
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: searchTool }, token: pmToken, body: { input: { query: "billing" } } })).status, 200);

  // ── The PM turn's tools ────────────────────────────────────────────────
  assert.equal((await api.call("post", "/api/planning/tools", { token: pmToken, body: { tool: "context", input: { query: "tags" } } })).status, 200);
  assert.equal((await api.call("post", "/api/planning/tools", { token: pmToken, body: { tool: "context", input: { owner: "me" } } })).status, 400);
  // A harness hook on a chat turn asks with the turn's token.
  assert.equal((await api.call("post", "/api/agent/tools/approval", { token: pmToken, body: { tool: "Bash", input: { command: "gh pr create --fill" } } })).status, 200);

  // ── The voice turn's tools ─────────────────────────────────────────────
  assert.equal((await api.call("post", "/api/voice/tools/{key}", { params: { key: "status" }, token: voiceToken, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/voice/tools/{key}", { params: { key: "status" }, token: voiceToken, body: { input: { projectId: 7 } } })).status, 400);
  assert.equal((await api.call("post", "/api/voice/tools/{key}", { params: { key: "status" }, token: voiceToken, body: { input: { projectId: "proj_gone" } } })).status, 404);
  assert.equal((await api.call("post", "/api/voice/tools/{key}", { params: { key: "launch" }, token: voiceToken, body: {} })).status, 404);
  assert.equal(
    (await api.call("post", "/api/voice/tools/{key}", {
      params: { key: "start_work" },
      token: voiceToken,
      body: { input: { projectId: "proj_notes", taskId: ticketId, repoId: "repo_notes", confirmationKey: "not-issued" } },
    })).status,
    409,
  );

  // ── The broker's mint, on the PM turn's subscription capability ────────
  assert.equal((await api.call("post", "/api/broker/mint", { token: capability, body: {} })).status, 400, "the vault key is not sealed to the broker yet");
  const settings = await raw("GET", "/api/broker/settings");
  await raw("POST", "/api/broker/vault-key", { envelope: await sealVaultKeyForRecipient(vaultKey, settings.publicKey) });
  assert.equal((await api.call("post", "/api/broker/mint", { token: capability, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/broker/mint", { body: { token: capability } })).status, 200, "a cached token, with the capability in the body");
  refuseRefresh = true;
  assert.equal((await api.call("post", "/api/broker/mint", { token: capability, body: { forceRefresh: true } })).status, 409);

  // ── A run that has finished keeps its lease until the worker lets go ───
  await command("run.cancel", { runId: run.runId });
  assert.equal((await api.call("post", "/api/agent/tools/status", { token })).status, 400);

  api.done();
});
