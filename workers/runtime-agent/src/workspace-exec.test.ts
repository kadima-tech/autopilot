import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { execInWorkspace } from "./workspace-exec";

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

async function checkout(t: test.TestContext) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "exec-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return { transport: { dataDir: dir, controlBase: "http://x" }, workspace: dir };
}

test("a test command reports its exit status and output tail", async (t) => {
  const { transport, workspace } = await checkout(t);
  const base = { workstreamId: "ws_1", action: "test", workspace, detached: false };
  const pass = await execInWorkspace({ ...base, command: `node -e 'console.log("42 passing")'` }, transport);
  assert.equal(pass.ok, true);
  assert.match(pass.output ?? "", /42 passing/);
  const fail = await execInWorkspace({ ...base, command: `node -e 'console.error("boom");process.exit(3)'` }, transport);
  assert.equal(fail.ok, false);
  assert.match(fail.detail, /status 3/);
  assert.match(fail.output ?? "", /boom/);
  const missing = await execInWorkspace({ ...base, command: "no-such-binary-xyz" }, transport);
  assert.equal(missing.ok, false);
  assert.match(missing.detail, /Could not start/);
});

test("a capture returns the PNG the command wrote for the route", async (t) => {
  const { transport, workspace } = await checkout(t);
  const script = `require("fs").writeFileSync(process.argv[1], Buffer.from("${PNG}", "base64")); if (process.argv[2] !== "design") process.exit(2)`;
  const result = await execInWorkspace(
    { workstreamId: "ws_1", action: "capture", workspace, route: "design", detached: false, command: `node -e '${script}' {out} {route}` },
    transport,
  );
  assert.equal(result.ok, true, result.detail);
  assert.equal(result.screenshot?.data, PNG);
  const none = await execInWorkspace({ workstreamId: "ws_1", action: "capture", workspace, detached: false, command: `node -e 0` }, transport);
  assert.equal(none.ok, false);
});

test("a run starts detached and a missing checkout is explained", async (t) => {
  const { transport, workspace } = await checkout(t);
  const started = await execInWorkspace({ workstreamId: "ws_1", action: "run", workspace, detached: true, command: "node -e 0" }, transport);
  assert.equal(started.ok, true);
  assert.match(started.detail, /Started/);
  const gone = await execInWorkspace({ workstreamId: "ws_9", action: "test", detached: false, command: "node -e 0" }, transport);
  assert.equal(gone.ok, false);
  assert.match(gone.detail, /no checkout/);
});
