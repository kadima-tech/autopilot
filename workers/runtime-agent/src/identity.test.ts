import assert from "node:assert/strict";
import { mkdtemp, rm, stat, readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { runtimeFingerprint } from "@autopilot/contracts";
import { FileSecretStore, loadOrCreateRuntimeIdentity, runtimeIdentityDir } from "./identity";

async function tempStore(t: { after: (fn: () => Promise<void>) => void }) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-runtime-identity-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return { dir, store: new FileSecretStore(dir) };
}

test("a runtime generates one key pair, stores only in the secure store, and reuses it", async (t) => {
  const { dir, store } = await tempStore(t);
  const first = await loadOrCreateRuntimeIdentity("rt_a", { store });
  assert.match(first.publicKey, /^x25519:[A-Za-z0-9_-]{43}$/);
  assert.equal(first.fingerprint, runtimeFingerprint(first.publicKey));
  assert.match(first.fingerprint, /^rtfp(-[0-9A-F]{4}){5}$/);
  assert.ok(first.privateKey.length > 0);
  assert.ok(!first.publicKey.includes(first.privateKey));

  const second = await loadOrCreateRuntimeIdentity("rt_a", { store });
  assert.equal(second.publicKey, first.publicKey);
  assert.equal(second.fingerprint, first.fingerprint);
  assert.equal(second.privateKey, first.privateKey);

  const other = await loadOrCreateRuntimeIdentity("rt_b", { store });
  assert.notEqual(other.publicKey, first.publicKey);

  const file = path.join(dir, "runtime-identity_rt_a.key");
  const mode = (await stat(file)).mode & 0o777;
  assert.equal(mode, 0o600, "the headless fallback is mode 600");
  const stored = await readFile(file, "utf8");
  assert.ok(stored.startsWith("v1:"));
});

test("the identity that goes on the wire contains public material only", async (t) => {
  const { store } = await tempStore(t);
  const identity = await loadOrCreateRuntimeIdentity("rt_wire", { store });
  const hello = JSON.stringify({
    type: "hello",
    runtimeId: identity.runtimeId,
    publicKey: identity.publicKey,
    fingerprint: identity.fingerprint,
  });
  assert.ok(!hello.includes(identity.privateKey), "the private key is not in the hello");
  assert.ok(!hello.includes("v1:"), "the stored wrapper is not in the hello");
  assert.ok(hello.includes(identity.fingerprint));
});

test("a corrupt stored identity fails without echoing key material", async (t) => {
  const { dir, store } = await tempStore(t);
  const file = path.join(dir, "runtime-identity_rt_bad.key");
  await writeFile(file, "v1:not-a-private-key", { mode: 0o600 });
  await assert.rejects(
    () => loadOrCreateRuntimeIdentity("rt_bad", { store }),
    (err: Error) => {
      assert.match(err.message, /corrupt/);
      assert.ok(!err.message.includes("not-a-private-key"));
      return true;
    },
  );
});

test("the file store resolves under the per-user config directory", () => {
  assert.equal(
    runtimeIdentityDir({ XDG_CONFIG_HOME: "/tmp/xdg" }, "linux"),
    "/tmp/xdg/autopilot/runtime-identity",
  );
  assert.equal(
    runtimeIdentityDir({ AUTOPILOT_RUNTIME_KEY_DIR: "/tmp/identity" }, "linux"),
    "/tmp/identity",
  );
});
