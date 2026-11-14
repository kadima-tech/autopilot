import assert from "node:assert/strict";
import test from "node:test";
import {
  canRuntimeReceiveLeases,
  isRuntimePublicKey,
  normalizeRuntimePublicKey,
  parseRuntimeApprovalState,
  runtimeApprovalLabel,
  runtimeApprovalNeedsDecision,
  runtimeFingerprint,
  runtimeIdentityAfterHello,
  sameRuntimeKey,
  type RuntimeIdentityRecord,
} from "./runtime-identity";

/** Fixed vectors: raw bytes 0..31 and an all-zero key. */
const KEY_A = "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
const FINGERPRINT_A = "rtfp-E805-33A1-553B-90EF-3A88";
const KEY_ZERO = "x25519:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const FINGERPRINT_ZERO = "rtfp-2E80-1838-CE70-A312-9C01";
const KEY_OTHER = "x25519:__________________________________________";

function record(overrides: Partial<RuntimeIdentityRecord> = {}): RuntimeIdentityRecord {
  return {
    publicKey: KEY_A,
    fingerprint: FINGERPRINT_A,
    approvalState: "approved",
    legacyUnclaimed: false,
    ...overrides,
  };
}

test("the key format is one canonical x25519 wire value", () => {
  assert.equal(normalizeRuntimePublicKey(KEY_A), KEY_A);
  assert.equal(normalizeRuntimePublicKey(`  ${KEY_A}  `), KEY_A);
  assert.equal(normalizeRuntimePublicKey(KEY_A.slice("x25519:".length)), KEY_A);
  assert.equal(normalizeRuntimePublicKey("ed25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"), null);
  assert.equal(normalizeRuntimePublicKey("x25519:short"), null);
  assert.equal(normalizeRuntimePublicKey("x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="), null);
  assert.equal(normalizeRuntimePublicKey(null), null);
  assert.ok(isRuntimePublicKey(KEY_A));
  assert.ok(!isRuntimePublicKey(KEY_OTHER));
  assert.ok(sameRuntimeKey(KEY_A, KEY_A));
  assert.ok(!sameRuntimeKey(KEY_A, KEY_ZERO));
  assert.ok(!sameRuntimeKey(null, null), "two absent keys are not a match");
});

test("the fingerprint is derived once, from the raw key", () => {
  assert.equal(runtimeFingerprint(KEY_A), FINGERPRINT_A);
  assert.equal(runtimeFingerprint(KEY_ZERO), FINGERPRINT_ZERO);
  assert.equal(runtimeFingerprint(KEY_A), runtimeFingerprint(` ${KEY_A} `));
  assert.equal(runtimeFingerprint("nonsense"), null);
  assert.match(FINGERPRINT_A, /^rtfp(-[0-9A-F]{4}){5}$/);
});

test("approval state parsing is strict and only approved means leases", () => {
  for (const state of ["pending", "approved", "rejected", "removed"] as const) {
    assert.equal(parseRuntimeApprovalState(state), state);
    assert.equal(canRuntimeReceiveLeases(state), state === "approved");
    assert.equal(runtimeApprovalNeedsDecision(state), state === "pending");
    assert.ok(runtimeApprovalLabel(state).length > 0);
  }
  assert.equal(parseRuntimeApprovalState("approved-ish"), null);
  assert.equal(parseRuntimeApprovalState(undefined), null);
});

test("an unknown runtime is enrolled as pending, never approved", () => {
  const transition = runtimeIdentityAfterHello(null, { publicKey: KEY_A, fingerprint: FINGERPRINT_A });
  assert.equal(transition.outcome, "enrolled");
  assert.equal(transition.state, "pending");
  assert.equal(transition.fingerprint, FINGERPRINT_A);
  assert.equal(transition.keyChanged, false);
  assert.match(transition.reason, /pending approval/);
});

test("an approved key stays approved and a pending key stays pending", () => {
  const approved = runtimeIdentityAfterHello(record(), { publicKey: KEY_A, fingerprint: FINGERPRINT_A });
  assert.equal(approved.outcome, "approved");
  assert.equal(approved.state, "approved");

  const pending = runtimeIdentityAfterHello(record({ approvalState: "pending" }), {
    publicKey: KEY_A,
    fingerprint: FINGERPRINT_A,
  });
  assert.equal(pending.outcome, "pending");
  assert.equal(pending.state, "pending");
});

test("a changed key is a new device and never inherits the old approval", () => {
  const transition = runtimeIdentityAfterHello(record(), { publicKey: KEY_ZERO, fingerprint: FINGERPRINT_ZERO });
  assert.equal(transition.outcome, "key-changed");
  assert.equal(transition.state, "pending");
  assert.equal(transition.keyChanged, true);
  assert.equal(transition.previousFingerprint, FINGERPRINT_A);
  assert.match(transition.reason, /does not inherit/);
});

test("removal requires approval again; rejection refuses the same key", () => {
  const removed = runtimeIdentityAfterHello(record({ approvalState: "removed" }), {
    publicKey: KEY_A,
    fingerprint: FINGERPRINT_A,
  });
  assert.equal(removed.outcome, "pending");
  assert.equal(removed.state, "pending");

  const rejected = runtimeIdentityAfterHello(record({ approvalState: "rejected" }), {
    publicKey: KEY_A,
    fingerprint: FINGERPRINT_A,
  });
  assert.equal(rejected.outcome, "rejected");
  assert.equal(rejected.state, "rejected");

  const replaced = runtimeIdentityAfterHello(record({ approvalState: "rejected" }), {
    publicKey: KEY_ZERO,
    fingerprint: FINGERPRINT_ZERO,
  });
  assert.equal(replaced.outcome, "key-changed");
  assert.equal(replaced.state, "pending");
});

test("a pre-key runtime is grandfathered exactly once onto its first key", () => {
  const transition = runtimeIdentityAfterHello(
    record({ publicKey: null, fingerprint: null, approvalState: "approved", legacyUnclaimed: true }),
    { publicKey: KEY_A, fingerprint: FINGERPRINT_A },
  );
  assert.equal(transition.outcome, "grandfathered");
  assert.equal(transition.state, "approved");
  assert.equal(transition.grandfathered, true);
  assert.match(transition.reason, /grandfathering/);

  // The same row after grandfathering: a later different key is not grandfathered.
  const changed = runtimeIdentityAfterHello(
    record({ publicKey: KEY_A, fingerprint: FINGERPRINT_A, approvalState: "approved", legacyUnclaimed: false }),
    { publicKey: KEY_ZERO, fingerprint: FINGERPRINT_ZERO },
  );
  assert.equal(changed.outcome, "key-changed");
});

test("a missing or mismatched key is invalid rather than silently pending", () => {
  assert.equal(runtimeIdentityAfterHello(null, null).outcome, "invalid");
  assert.equal(runtimeIdentityAfterHello(null, { publicKey: "x25519:short" }).outcome, "invalid");
  const mismatch = runtimeIdentityAfterHello(null, { publicKey: KEY_A, fingerprint: FINGERPRINT_ZERO });
  assert.equal(mismatch.outcome, "invalid");
  assert.match(mismatch.reason, /fingerprint/);
});
