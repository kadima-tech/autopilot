import assert from "node:assert/strict";
import { createHash, generateKeyPairSync } from "node:crypto";

const runtimeFingerprint = (publicKey) => {
  const raw = Buffer.from(publicKey.slice("x25519:".length), "base64url");
  const hex = createHash("sha256").update("autopilot.runtime-key.v1").update("\0").update(raw).digest().subarray(0, 10).toString("hex").toUpperCase();
  return `rtfp-${hex.match(/.{4}/g).join("-")}`;
};

// `revocation` waits to be disconnected as removed; `vault` waits for a vault push.
const [base, token, expect = "revocation"] = process.argv.slice(2);
const { publicKey: key } = generateKeyPairSync("x25519");
const publicKey = `x25519:${key.export({ format: "jwk" }).x}`;
const ws = new WebSocket(`${base.replace(/^http/, "ws")}/api/worker`);
const hello = () => ws.send(JSON.stringify({
  type: "hello", runtimeId: "rt_control", token, name: "Runtime control test",
  host: "localhost", os: "linux", arch: "x64", publicKey,
  fingerprint: runtimeFingerprint(publicKey), capabilities: { protocol: 2, adapters: ["scripted"] },
}));
let approved = false;
let ready = false;
let timer;
ws.addEventListener("open", hello);
ws.addEventListener("message", async ({ data }) => {
  const message = JSON.parse(String(data));
  if (ready && expect === "vault" && message.type === "vault.update") {
    clearTimeout(timer);
    console.log("vault pushed");
    process.exit(0);
  }
  if (message.type !== "hello.ok") return;
  if (!approved) {
    approved = true;
    const response = await fetch(`${base}/api/runtimes/rt_control/approve`, {
      method: "POST", headers: { authorization: `Bearer ${token}` },
    });
    assert.equal(response.status, 200);
    hello();
  } else if (!ready && message.approval?.state === "approved") {
    ready = true;
    console.log("approved worker connected");
    timer = setTimeout(() => {
      console.error(expect === "vault" ? "No vault push arrived" : "The removed runtime's socket stayed open");
      process.exit(1);
    }, expect === "vault" ? 15000 : 5000);
  }
});
ws.addEventListener("close", ({ code, reason }) => {
  clearTimeout(timer);
  assert.equal(ready, true, "the worker must connect before it is revoked");
  assert.equal(code, 4004);
  assert.equal(reason, "runtime removed");
});
