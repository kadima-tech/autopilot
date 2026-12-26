import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { crc32, deflateSync } from "node:zlib";
import {
  createRecoveryKey,
  createVaultKey,
  encryptHarnessCredential,
  sealVaultKeyForRecipient,
  wrapVaultKeyForRecovery,
} from "./crypto";
import { contract } from "./harness";
import { connectWorker } from "./worker";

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

function tempRepository(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "autopilot-agent-repo-"));
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@localhost", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@localhost" };
  execFileSync("git", ["init", "--quiet", "-b", "main", dir], { env });
  writeFileSync(path.join(dir, "README.md"), "# Billing\n");
  execFileSync("git", ["-C", dir, "add", "-A"], { env });
  execFileSync("git", ["-C", dir, "commit", "--quiet", "-m", "init"], { env });
  return dir;
}

test("agent endpoints answer as documented", async (t) => {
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
    "/api/agent/tools/release",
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
  assert.equal((await api.call("post", "/api/agent/tools/credential-file", { body: {} })).status, 401);
  for (const route of ["status", "write"]) {
    assert.equal((await api.call("post", `/api/agent/tools/credential-file/{id}/${route}`, { params: { id: "apv_unknown" }, body: {} })).status, 401);
  }
  const phoneFile = { params: { id: "file_unknown" }, token: "not-a-file-token" };
  assert.equal((await api.call("get", "/api/agent/tools/device-files/{id}", phoneFile)).status, 401);
  assert.equal((await api.call("put", "/api/agent/tools/device-files/{id}", { ...phoneFile, body: "app", headers: { "content-type": "application/octet-stream" } })).status, 401);
  const link = { params: { id: "link_unknown" }, token: "not-a-link-token" };
  assert.equal((await api.call("get", "/api/agent/tools/device-links/{id}", link)).status, 426);
  assert.equal((await api.call("post", "/api/agent/tools/investigate/{op}", { params: { op: "targets" }, body: {} })).status, 401);
  assert.equal((await api.call("post", "/api/agent/tools/desktop/{op}", { params: { op: "status" }, body: {} })).status, 401);
  assert.equal((await api.call("get", "/api/agent/tools/approval/{id}", { params: { id: "apv_unknown" } })).status, 401);
  const searchTool = "autopilot.github.repository.search";
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: searchTool }, body: { input: {} } })).status, 401);
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: "no.such.tool" }, body: {}, token: "any" })).status, 404);
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: searchTool }, body: {}, token: "not-a-run-token" })).status, 401);
  assert.equal((await api.call("post", "/api/planning/tools", { body: { tool: "teleport" } })).status, 400, "the body is checked before the token");
  assert.equal((await api.call("post", "/api/planning/tools", { body: { tool: "context" } })).status, 401);
  assert.equal((await api.call("post", "/api/voice/tools/{key}", { params: { key: "status" }, body: {}, token: "not-a-voice-token" })).status, 401);
  assert.equal((await api.call("post", "/api/broker/mint", { body: { token: "not-a-capability" } })).status, 401);

  await api.run("project.addRepository", { projectId: "proj_notes", name: "billing", sourcePath: secondRepo });

  const worker = await connectWorker(t, api, {
    capabilities: { adapters: ["scripted", "codex"], models: [], cwdWorktrees: true, maxConcurrent: 4, protocol: 2, supervisorChat: true, voiceChat: true, desktop: true, desktopKinds: ["container", "microvm", "macos"], credentialFiles: true },
  });

  const vaultKey = await createVaultKey();
  await api.run("harness.vault.save", {
    recoveryWrap: await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey()),
    recipients: [{ kind: "runtime", id: "rt_local", fingerprint: worker.fingerprint, envelope: await sealVaultKeyForRecipient(vaultKey, worker.publicKey) }],
  });
  const profile = await api.run("harness.profile.create", { harnessId: "codex", name: "Contract" });
  await api.setup("post", "/api/broker/accounts", { body: {
    harnessId: "codex",
    accountId: "acct-contract",
    profileId: profile.profile.id,
    ciphertext: await encryptHarnessCredential(vaultKey, "rt-contract"),
    tokenEndpoint,
  } });

  await api.run("project.update", { projectId: "proj_notes", configuration: { guardrails: true, virtualDesktop: { enabled: true } } });
  const ticket = await api.run("projectTask.create", { projectId: "proj_notes", title: "Add note tags" });
  const ticketId: string = ticket.taskId;
  const started = await api.run("task.create", { projectId: "proj_notes", title: "Add note tags", adapter: "scripted", projectTaskId: ticketId });
  const conversation = await api.setup("post", "/api/projects/{projectId}/planning", { params: { projectId: "proj_notes" }, body: {} });
  await api.setup("post", "/api/planning/conversations/{id}/messages", { params: { id: conversation.conversation.id }, body: { text: "What is on the board?", requestId: "contract-1", adapter: "codex" } });
  await api.setup("post", "/api/voice/messages", { body: { text: "What is going on with everything?", requestKey: "contract-voice-1" } });
  const run = await worker.lease((lease) => lease.runId === started.runId, "the engineering lease");
  const pm = await worker.lease((lease) => lease.chat?.surface === "planning", "the PM lease");
  const voice = await worker.lease((lease) => lease.chat?.surface === "supervisor", "the voice lease");
  const token = run.tools!.token;
  const pmToken = pm.tools!.token;
  const voiceToken = voice.tools!.token;
  const capability = pm.broker!.token;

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
  const desktopCall = api.call("post", "/api/agent/tools/desktop/{op}", { params: { op: "status" }, token, body: {} });
  const desktopRequest = await worker.waitFor(() => worker.messages.find((message) => message.type === "desktop.exec"), "the desktop.exec request");
  assert.equal(desktopRequest.runId, run.runId);
  assert.equal(desktopRequest.kind, "container", "the project's kind, the lightest by default");
  worker.send({ type: "workspace.exec.result", requestId: desktopRequest.requestId, ok: true, detail: "No desktop is running for this run.", output: "No desktop is running for this run." });
  assert.equal((await desktopCall).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/desktop/{op}", { params: { op: "reboot" }, token, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/agent/tools/forge-access", { token })).status, 409, "the seeded repository is a local path with no forge credential");

  const asked = await api.call("post", "/api/agent/tools/approval", { token, body: { tool: "mcp__tracker__create_issue", input: { title: "Spec the export" } } });
  assert.equal(asked.status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/approval", { token, body: { input: {} } })).status, 400);
  assert.equal((await api.call("get", "/api/agent/tools/approval/{id}", { params: { id: asked.body.result.approvalId }, token })).status, 200);
  assert.equal((await api.call("get", "/api/agent/tools/approval/{id}", { params: { id: "apv_unknown" }, token })).status, 400);

  assert.equal((await api.call("post", "/api/agent/tools/access/propose", { token, body: { environment: "Notes / Production" } })).status, 400);
  const proposed = await api.call("post", "/api/agent/tools/access/propose", {
    token,
    body: { environment: "Notes / Production", kind: "a database", identity: "autopilot-reader", setupMode: "manual", steps: [], discovery: "Access is managed by hand." },
  });
  assert.equal(proposed.status, 200);
  const grantId: string = proposed.body.result.grant.id;
  await api.run("approval.resolve", { approvalId: proposed.body.result.approvalId, decision: "approved" });
  assert.equal((await api.call("post", "/api/agent/tools/access/read", { token, body: { grantId } })).status, 400, "the credential is not stored yet");
  await api.setup("post", "/api/access-grants/{id}/credential", { params: { id: grantId }, body: { ciphertext: await encryptHarnessCredential(vaultKey, "postgres://reader@db") } });
  assert.equal((await api.call("post", "/api/agent/tools/access/read", { token, body: { environment: "Notes / Production" } })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/access/write", { token, body: { grantId } })).status, 400);
  const write = await api.call("post", "/api/agent/tools/access/write", { token, body: { grantId, target: "notes table", operation: "Add a tags column" } });
  assert.equal(write.status, 200);
  const id: string = write.body.result.approvalId;
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/status", { params: { id }, token, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/status", { params: { id: "apv_unknown" }, token, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/authorize", { params: { id }, token, body: {} })).status, 400, "not approved yet");
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/complete", { params: { id }, token, body: { result: "done" } })).status, 400, "not authorized yet");
  await api.run("approval.resolve", { approvalId: id, decision: "approved" });
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/authorize", { params: { id }, token, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/access/write/{id}/complete", { params: { id }, token, body: { result: "Added the tags column." } })).status, 200);

  const tool = async (name: string, args: Record<string, unknown>) =>
    (await api.call("post", "/api/mcp", { token, body: { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } } })).body.result.structuredContent;
  const { questionId } = await tool("ask_user", { question: "Test on what?", options: [{ title: "Emulator" }, { title: "Physical device", detail: "Has a camera" }] });
  assert.equal((await tool("read_answer", { questionId })).status, "pending");
  const question = (await api.call("get", "/api/pending")).body.items.find((item: { links: { approvalId: string } }) => item.links.approvalId === questionId);
  assert.deepEqual(question.actions, ["choose", "answer"]);
  assert.deepEqual(question.options.map((option: { number: number }) => option.number), [1, 2]);
  await api.run("approval.resolve", { approvalId: questionId, decision: "approved", option: 2 });
  assert.equal((await tool("read_answer", { questionId })).option, 2);

  const configRequest = await api.call("post", "/api/planning/tools", {
    token: pmToken,
    body: { tool: "config", input: { requestKey: "NOTES_TOKEN", name: "Notes token", purpose: "Encrypt into the secrets file", secret: true } },
  });
  assert.equal(configRequest.status, 200);
  const configRequestId: string = configRequest.body.result?.result?.requestId ?? configRequest.body.result?.requestId;
  await api.run("config.value.save", { requestId: configRequestId, value: "tok_contract_9f8e7d6c", scope: "project" });
  assert.equal((await api.call("post", "/api/agent/tools/credential-file", { token, body: { name: "NOTES_TOKEN", path: "../outside" } })).status, 400);
  const credentialRequest = await api.call("post", "/api/agent/tools/credential-file", { token, body: { name: "NOTES_TOKEN", path: "secrets/notes.token", reason: "Encrypt it into secrets.enc.yaml" } });
  assert.equal(credentialRequest.status, 200);
  const credentialId: string = credentialRequest.body.result.approvalId;
  assert.equal((await api.call("post", "/api/agent/tools/credential-file/{id}/status", { params: { id: credentialId }, token, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/credential-file/{id}/status", { params: { id: "apv_unknown" }, token, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/agent/tools/credential-file/{id}/write", { params: { id: credentialId }, token, body: {} })).status, 400, "not approved yet");
  await api.run("approval.resolve", { approvalId: credentialId, decision: "approved" });
  const credentialWrite = api.call("post", "/api/agent/tools/credential-file/{id}/write", { params: { id: credentialId }, token, body: {} });
  const credentialFrame = await worker.waitFor(() => worker.messages.find((message) => message.type === "credential.file.write"), "the credential.file.write request");
  assert.equal(credentialFrame.path, "secrets/notes.token");
  assert.ok(!JSON.stringify(credentialFrame).includes("tok_contract_9f8e7d6c"), "the value travels sealed");
  worker.send({ type: "workspace.exec.result", requestId: credentialFrame.requestId, ok: true, detail: "Wrote NOTES_TOKEN (21 bytes) into secrets/notes.token." });
  const credentialWritten = await credentialWrite;
  assert.equal(credentialWritten.status, 200);
  assert.ok(!JSON.stringify(credentialWritten.body).includes("tok_contract_9f8e7d6c"));

  const check = { input: { kind: "check", name: "Tests", state: "passed", detail: "12 passed" } };
  assert.equal((await api.call("post", "/api/agent/tools/release", { token, body: check })).status, 400, "an engineering run holds no release tool");
  await api.run("project.update", { projectId: "proj_notes", configuration: { guardrails: true, virtualDesktop: { enabled: true }, playbook: { release: "1. Tag the version.\n2. Push the tag." } } });
  const release = await api.run("release.start", { projectId: "proj_notes" });
  const releaseRun = await worker.lease((lease) => lease.workstreamId === release.release.workstreamId, "the release lease");
  const releaseToken = releaseRun.tools!.token;
  assert.equal((await api.call("post", "/api/agent/tools/release", { token: releaseToken, body: check })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/release", { token: releaseToken, body: { input: { kind: "outcome", state: "released" } } })).status, 400, "an outcome names what happened");

  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: searchTool }, token, body: { input: { query: "billing" } } })).status, 403);
  assert.equal((await api.call("post", "/api/agent/tools/call/{key}", { params: { key: searchTool }, token: pmToken, body: { input: { query: "billing" } } })).status, 200);

  assert.equal((await api.call("post", "/api/planning/tools", { token: pmToken, body: { tool: "context", input: { query: "tags" } } })).status, 200);
  assert.equal((await api.call("post", "/api/planning/tools", { token: pmToken, body: { tool: "context", input: { owner: "me" } } })).status, 400);
  const evidence = (workstreamId: string) => ({ tool: "evidence", input: { tiles: [{ kind: "run", workstreamId }, { kind: "ci", workstreamId, check: "Unit" }] } });
  assert.equal((await api.call("post", "/api/planning/tools", { token: pmToken, body: evidence("ws_unknown") })).status, 400);
  assert.equal((await api.call("post", "/api/planning/tools", { token: pmToken, body: evidence(started.workstreamId) })).status, 200);
  assert.equal((await api.call("post", "/api/agent/tools/approval", { token: pmToken, body: { tool: "Bash", input: { command: "gh pr create --fill" } } })).status, 200);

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

  assert.equal((await api.call("post", "/api/broker/mint", { token: capability, body: {} })).status, 400, "the vault key is not sealed to the broker yet");
  const settings = await api.setup("get", "/api/broker/settings");
  await api.setup("post", "/api/broker/vault-key", { body: { envelope: await sealVaultKeyForRecipient(vaultKey, settings.publicKey) } });
  assert.equal((await api.call("post", "/api/broker/mint", { token: capability, body: {} })).status, 200);
  assert.equal((await api.call("post", "/api/broker/mint", { body: { token: capability } })).status, 200, "a cached token, with the capability in the body");
  refuseRefresh = true;
  assert.equal((await api.call("post", "/api/broker/mint", { token: capability, body: { forceRefresh: true } })).status, 409);

  await api.run("run.cancel", { runId: run.runId });
  assert.equal((await api.call("post", "/api/agent/tools/status", { token })).status, 400);

  api.done();
});
