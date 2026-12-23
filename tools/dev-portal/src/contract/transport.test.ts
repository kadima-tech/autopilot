import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import test from "node:test";
import { createVaultKey, sealVaultKeyForRecipient } from "./crypto";
import { contract } from "./harness";
import { connectWorker } from "./worker";

const SECRET = "contract-test-hook-secret";

test("git transport and CI webhook answer as documented", async (t) => {
  const api = await contract(t, ["transport"], { CI_RESPONDER_WEBHOOK_SECRET: SECRET });

  const git = (method: string, repoPath: string, options: { token?: string; headers?: Record<string, string>; query?: Record<string, string>; body?: string } = {}) =>
    api.call(method, "/api/git/{repo}/{path}", { params: { repo: "repo_notes.git", path: repoPath }, ...options });
  const refs = { query: { service: "git-upload-pack" } };
  const noToken = await git("get", "info/refs", refs);
  assert.equal(noToken.status, 401);
  assert.equal(noToken.headers.get("www-authenticate"), 'Basic realm="autopilot"');
  assert.equal((await git("get", "info/refs", { ...refs, token: "not-a-lease-token" })).status, 401);
  const basic = `Basic ${Buffer.from("x-access-token:not-a-lease-token").toString("base64")}`;
  assert.equal((await git("get", "info/refs", { ...refs, headers: { authorization: basic } })).status, 401);
  assert.equal((await git("post", "git-upload-pack", { body: "0000", headers: { "content-type": "application/x-git-upload-pack-request" } })).status, 401);
  assert.equal((await git("get", "HEAD")).status, 404, "the dumb protocol is never served");
  assert.equal((await git("get", "info/refs", { query: { service: "git-annex" } })).status, 404);
  assert.equal((await git("post", "objects/info/packs", { body: "", headers: { "content-type": "application/octet-stream" } })).status, 404);

  const worker = await connectWorker(t, api, {
    sharesDataDir: false,
    capabilities: { adapters: ["scripted"], models: ["scripted/deterministic"], workspaces: ["git"], protocol: 2 },
  });
  await api.run("task.create", { projectId: "proj_notes", title: "Fetch over git", adapter: "scripted" });
  const leaseToken = (await worker.lease((lease) => Boolean(lease.git), "a lease over git")).git!.token;
  const advertised = await git("get", "info/refs", { ...refs, token: leaseToken });
  assert.equal(advertised.status, 200);
  assert.equal(advertised.headers.get("content-type"), "application/x-git-upload-pack-advertisement");
  const fetched = await git("post", "git-upload-pack", { body: "0000", token: leaseToken, headers: { "content-type": "application/x-git-upload-pack-request" } });
  assert.equal(fetched.status, 200);

  const handoff = (method: string, options: { token?: string; headers?: Record<string, string>; body?: unknown } = {}) =>
    api.call(method, "/api/worker/handoffs/{id}", { params: { id: "switch_unknown" }, ...options });
  const packed = {
    "content-type": "application/octet-stream",
    "x-autopilot-package-sha256": "0".repeat(64),
    "x-autopilot-package-keys": JSON.stringify({ rt_local: await sealVaultKeyForRecipient(await createVaultKey(), worker.publicKey) }),
  };
  assert.equal((await handoff("get")).status, 401);
  assert.equal((await handoff("get", { token: leaseToken })).status, 401, "a lease reads only the work of its own workstream");
  assert.equal((await handoff("put", { body: "sealed", headers: packed })).status, 401);
  assert.equal((await handoff("delete", { body: { reason: "too large" }, token: leaseToken })).status, 401);

  // The CI webhook: GitHub signs the raw body, GitLab sends the secret itself.
  const hook = (body: string, headers: Record<string, string>) => api.call("post", "/api/hooks/ci", { body, headers });
  const sign = (body: string, secret = SECRET) => `sha256=${createHmac("sha256", secret).update(body).digest("hex")}`;
  const workflowRun = JSON.stringify({
    action: "completed",
    workflow_run: { id: 1, name: "CI", head_branch: "main", head_sha: "a".repeat(40), conclusion: "failure", html_url: "https://github.com/acme/notes-api/actions/runs/1" },
    repository: { full_name: "acme/notes-api", default_branch: "main" },
  });
  assert.equal((await hook(workflowRun, { "x-github-event": "workflow_run", "x-hub-signature-256": sign(workflowRun) })).status, 204);
  const pipeline = JSON.stringify({ object_attributes: { id: 2, ref: "main", sha: "b".repeat(40), status: "success" }, project: { path_with_namespace: "acme/notes-api", default_branch: "main" } });
  assert.equal((await hook(pipeline, { "x-gitlab-event": "Pipeline Hook", "x-gitlab-token": SECRET })).status, 204);
  assert.equal((await hook(workflowRun, { "x-github-event": "workflow_run", "x-hub-signature-256": sign(workflowRun, "wrong") })).status, 401);
  assert.equal((await hook(pipeline, { "x-gitlab-token": "wrong" })).status, 401);
  assert.equal((await hook(workflowRun, { "x-github-event": "workflow_run" })).status, 401, "an unsigned delivery is refused");
  assert.equal((await hook("not json", { "x-hub-signature-256": sign("not json") })).status, 400);

  api.done();
});
