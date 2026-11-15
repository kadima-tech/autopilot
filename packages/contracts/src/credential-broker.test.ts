import assert from "node:assert/strict";
import test from "node:test";
import {
  billingEvidenceLabel,
  billingModeDescription,
  billingModeLabel,
  brokerAccountStatusLabel,
  brokerErrorMessage,
  isBillingMode,
  isSubscriptionHarness,
  isTerminalRefreshError,
  normalizeBillingMode,
  reconnectInstruction,
  reconnectReasonLabel,
  subscriptionBillingLabel,
  vendorRefreshErrorCode,
} from "./credential-broker";
import { openSealedValue, sealedBoxPublicKey, sealBytesForRecipient } from "./harness-credentials";

const SECRET = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

test("billing is explicit and never inferred from an unknown value", () => {
  assert.equal(normalizeBillingMode("subscription"), "subscription");
  assert.equal(normalizeBillingMode(" CREDITS "), "credits");
  assert.equal(normalizeBillingMode("maybe"), null);
  assert.equal(normalizeBillingMode(""), null);
  assert.equal(isBillingMode("subscription"), true);
  assert.equal(isBillingMode("default"), false);
  assert.equal(billingModeLabel("subscription"), "Subscription usage");
  assert.equal(billingModeLabel("credits"), "API credits");
  assert.match(billingModeDescription("credits"), /API key/);
});

test("unproven subscription billing keeps saying so", () => {
  assert.equal(billingEvidenceLabel("unverified"), "Live billing test not recorded — credit-backed until proven");
  assert.equal(billingEvidenceLabel("recorded"), "Live billing test recorded");
  assert.equal(subscriptionBillingLabel("unverified"), "Subscription usage (unverified)");
  assert.equal(subscriptionBillingLabel("recorded"), "Subscription usage");
});

test("a reconnect never suggests falling back to credits", () => {
  const text = reconnectInstruction("codex");
  assert.match(text, /Sign in to Codex again/);
  assert.match(text, /will not retry or switch to API credits/);
  assert.match(reconnectReasonLabel("refresh_token_reused"), /already used/);
  assert.match(reconnectReasonLabel("crash_during_refresh"), /could not be saved/);
  assert.match(reconnectReasonLabel("something_else"), /did not succeed/);
});

test("broker errors are actionable and never contain a token", () => {
  assert.match(brokerErrorMessage("broker_unavailable"), /did not fall back to API credits/);
  assert.match(brokerErrorMessage("lease_lost"), /stopped instead of racing/);
  assert.match(brokerErrorMessage("vault_unavailable"), /Seal the vault key/);
  for (const code of ["broker_unavailable", "capability_invalid", "account_missing", "refresh_failed"] as const) {
    assert.doesNotMatch(brokerErrorMessage(code), /Bearer|access_token|refresh_token=/);
  }
  assert.equal(brokerAccountStatusLabel("needs_reconnect"), "Needs reconnect");
  assert.equal(isSubscriptionHarness("grok"), true);
  assert.equal(isSubscriptionHarness("claude"), false);
});

test("terminal vendor errors are distinguished from transient ones", () => {
  assert.equal(isTerminalRefreshError("refresh_token_reused"), true);
  assert.equal(isTerminalRefreshError("invalid_grant"), true);
  assert.equal(isTerminalRefreshError("server_error"), false);
  assert.equal(vendorRefreshErrorCode({ error: "invalid_grant" }), "invalid_grant");
  assert.equal(vendorRefreshErrorCode({ error: { code: "refresh_token_invalidated" } }), "refresh_token_invalidated");
  assert.equal(vendorRefreshErrorCode({ message: "nope" }), "refresh_rejected");
});

test("the broker's vault-key envelope reuses the sealed-box scheme", async () => {
  const publicKey = await sealedBoxPublicKey(SECRET);
  assert.match(publicKey, /^x25519:[A-Za-z0-9_-]{43}$/);
  const envelope = await sealBytesForRecipient(new TextEncoder().encode("vault"), publicKey);
  assert.equal(envelope.alg, "x25519-xsalsa20-poly1305-sealedbox");
  const opened = await openSealedValue(envelope, SECRET);
  assert.equal(new TextDecoder().decode(opened), "vault");
});
