/*
 * Runtime identity and approval.
 *
 * A runtime is a machine that runs leases. The shared worker token only proves
 * that a machine knows the control plane's enrollment secret; it does not say
 * that the operator trusts *this* machine. So the worker also owns an X25519
 * key pair, keeps the private half in the OS secure store, and presents the
 * public half (and this file's fingerprint) on every hello.
 *
 * The fingerprint is the only identity a human compares between the worker's
 * log and the approval screen. It is derived here once so the worker, the API
 * and the native app cannot disagree about it.
 */

import { createHash } from "node:crypto";

/** The only key algorithm this protocol accepts. */
export const RUNTIME_KEY_ALGORITHM = "x25519";

/** `x25519:` + unpadded base64url of the raw 32-byte public key. */
export const RUNTIME_PUBLIC_KEY_PREFIX = `${RUNTIME_KEY_ALGORITHM}:`;

/** Raw X25519 public keys are 32 bytes. */
export const RUNTIME_PUBLIC_KEY_BYTES = 32;

/** A domain separator keeps these fingerprints from colliding with any other SHA-256 use. */
export const RUNTIME_FINGERPRINT_DOMAIN = "autopilot.runtime-key.v1";

/** How many digest bytes the short, human-readable fingerprint keeps. */
export const RUNTIME_FINGERPRINT_BYTES = 10;

/** `rtfp-1234-abcd-…`: a fixed prefix plus five groups of four hex characters. */
export const RUNTIME_FINGERPRINT_PREFIX = "rtfp";
export const RUNTIME_FINGERPRINT_GROUP_SIZE = 4;

const BASE64URL_32_BYTES = /^[A-Za-z0-9_-]{43}$/;

/**
 * Normalise a public key to the one wire form.
 *
 * Accepts the canonical `x25519:<base64url>` form, or the bare base64url body
 * for callers that already split the algorithm. Returns null for anything that
 * is not exactly one raw 32-byte X25519 public key, so a malformed or
 * mis-sized key is refused rather than stored and fingerprinted.
 */
export function normalizeRuntimePublicKey(value: unknown): string | null {
  if (typeof value !== "string") return null;
  let body = value.trim();
  if (!body) return null;
  const lower = body.toLowerCase();
  if (lower.startsWith(RUNTIME_PUBLIC_KEY_PREFIX)) {
    body = body.slice(RUNTIME_PUBLIC_KEY_PREFIX.length).trim();
  } else if (body.includes(":")) {
    // A different algorithm (`ed25519:`, `rsa:`) is not this protocol.
    return null;
  }
  if (!BASE64URL_32_BYTES.test(body)) return null;
  const raw = Buffer.from(body, "base64url");
  if (raw.length !== RUNTIME_PUBLIC_KEY_BYTES) return null;
  // Reject non-canonical trailing bits by requiring a byte-for-byte round trip.
  if (raw.toString("base64url") !== body) return null;
  return `${RUNTIME_PUBLIC_KEY_PREFIX}${body}`;
}

/** Whether `value` is one canonical X25519 public key. */
export function isRuntimePublicKey(value: unknown): boolean {
  return normalizeRuntimePublicKey(value) !== null;
}

/**
 * The short fingerprint a human compares between the worker log and the
 * approval screen.
 *
 * SHA-256 over a fixed domain separator and the raw public key, truncated to
 * ten bytes and grouped for reading. The algorithm is in the contract (and its
 * Rust port) so the worker never computes a second, different value.
 */
export function runtimeFingerprint(publicKey: unknown): string | null {
  const normalized = normalizeRuntimePublicKey(publicKey);
  if (!normalized) return null;
  const raw = Buffer.from(normalized.slice(RUNTIME_PUBLIC_KEY_PREFIX.length), "base64url");
  const digest = createHash("sha256")
    .update(RUNTIME_FINGERPRINT_DOMAIN)
    .update("\0")
    .update(raw)
    .digest();
  const hex = digest.subarray(0, RUNTIME_FINGERPRINT_BYTES).toString("hex").toUpperCase();
  const groups = hex.match(new RegExp(`.{1,${RUNTIME_FINGERPRINT_GROUP_SIZE}}`, "g")) ?? [];
  return `${RUNTIME_FINGERPRINT_PREFIX}-${groups.join("-")}`;
}

/** Whether two hello fingerprints name the same key. Null keys never match. */
export function sameRuntimeKey(a: string | null | undefined, b: string | null | undefined): boolean {
  const left = normalizeRuntimePublicKey(a);
  const right = normalizeRuntimePublicKey(b);
  return left !== null && left === right;
}

/* ------------------------------------------------------------------ */
/* Approval                                                            */
/* ------------------------------------------------------------------ */

export const RUNTIME_APPROVAL_STATES = ["pending", "approved", "rejected", "removed"] as const;

/**
 * Where a runtime sits in the approval lifecycle.
 *
 * - pending: connected and visible, but receives no leases.
 * - approved: the operator accepted this key; leases may be issued.
 * - rejected: the operator refused this key; the socket is closed and a
 *   reconnect presenting it is refused.
 * - removed: an approved runtime was removed; it receives nothing and a
 *   reconnect must be approved again.
 */
export type RuntimeApprovalState = (typeof RUNTIME_APPROVAL_STATES)[number];

export function parseRuntimeApprovalState(value: unknown): RuntimeApprovalState | null {
  return typeof value === "string" && (RUNTIME_APPROVAL_STATES as readonly string[]).includes(value)
    ? (value as RuntimeApprovalState)
    : null;
}

/** Only an approved key may receive leases. */
export function canRuntimeReceiveLeases(state: RuntimeApprovalState): boolean {
  return state === "approved";
}

/** A pending runtime is the one a user still has to decide about. */
export function runtimeApprovalNeedsDecision(state: RuntimeApprovalState): boolean {
  return state === "pending";
}

/** The label the native Runtimes screen and the API error text use. */
export function runtimeApprovalLabel(state: RuntimeApprovalState): string {
  switch (state) {
    case "pending":
      return "Pending approval";
    case "approved":
      return "Approved";
    case "rejected":
      return "Rejected";
    case "removed":
      return "Removed";
  }
}

/** The stored identity half of a runtime row, as the transition reads it. */
export interface RuntimeIdentityRecord {
  /** Canonical public key, or null for a row enrolled before keys existed. */
  publicKey: string | null;
  /** Derived from `publicKey`; null while no key has been presented. */
  fingerprint: string | null;
  approvalState: RuntimeApprovalState;
  /**
   * True for a runtime that predates per-device keys. Its first presented key
   * is approved once, so an existing `rt_local` does not stop after upgrade.
   */
  legacyUnclaimed: boolean;
}

/** What a first hello did to a runtime's identity. */
export type RuntimeIdentityOutcome =
  | "invalid"
  | "enrolled"
  | "pending"
  | "approved"
  | "key-changed"
  | "grandfathered"
  | "rejected";

export interface RuntimeIdentityTransition {
  outcome: RuntimeIdentityOutcome;
  state: RuntimeApprovalState;
  publicKey: string | null;
  fingerprint: string | null;
  /** The fingerprint on the row before this hello, when there was one. */
  previousFingerprint: string | null;
  /** A known id arrived with a different key; the old approval is not inherited. */
  keyChanged: boolean;
  /** This transition is the one-time upgrade grandfathering. */
  grandfathered: boolean;
  /** One sentence for the API log and for the worker's own log. */
  reason: string;
}

const INVALID = (reason: string): RuntimeIdentityTransition => ({
  outcome: "invalid",
  state: "pending",
  publicKey: null,
  fingerprint: null,
  previousFingerprint: null,
  keyChanged: false,
  grandfathered: false,
  reason,
});

/**
 * Decide what a hello means for one runtime.
 *
 * Pure so the API, the worker and the tests all read the same rules:
 * - a new id is pending, never enrolled straight into leases;
 * - the same key keeps the recorded state (approved stays approved, pending
 *   stays pending, removed must be approved again, rejected is refused);
 * - a different key is a new device: it returns to pending and never inherits
 *   the old approval;
 * - a pre-key row gets exactly one grandfathering approval onto its first key.
 */
export function runtimeIdentityAfterHello(
  existing: RuntimeIdentityRecord | null,
  presented: { publicKey: unknown; fingerprint?: unknown } | null,
): RuntimeIdentityTransition {
  const publicKey = normalizeRuntimePublicKey(presented?.publicKey);
  if (!publicKey) {
    return INVALID("the runtime did not present a valid X25519 public key");
  }
  const fingerprint = runtimeFingerprint(publicKey);
  if (!fingerprint) {
    return INVALID("the runtime's public key could not be fingerprinted");
  }
  if (presented?.fingerprint !== undefined && presented.fingerprint !== fingerprint) {
    return INVALID("the presented fingerprint does not match the public key");
  }
  if (!existing) {
    return {
      outcome: "enrolled",
      state: "pending",
      publicKey,
      fingerprint,
      previousFingerprint: null,
      keyChanged: false,
      grandfathered: false,
      reason: `new runtime key ${fingerprint} is pending approval; it receives no leases until a user approves it`,
    };
  }
  if (sameRuntimeKey(existing.publicKey, publicKey)) {
    switch (existing.approvalState) {
      case "approved":
        return {
          outcome: "approved",
          state: "approved",
          publicKey,
          fingerprint,
          previousFingerprint: existing.fingerprint,
          keyChanged: false,
          grandfathered: false,
          reason: `runtime key ${fingerprint} is approved`,
        };
      case "rejected":
        return {
          outcome: "rejected",
          state: "rejected",
          publicKey,
          fingerprint,
          previousFingerprint: existing.fingerprint,
          keyChanged: false,
          grandfathered: false,
          reason: `runtime key ${fingerprint} was rejected in the app`,
        };
      case "removed":
        return {
          outcome: "pending",
          state: "pending",
          publicKey,
          fingerprint,
          previousFingerprint: existing.fingerprint,
          keyChanged: false,
          grandfathered: false,
          reason: `runtime ${fingerprint} was removed; it is pending approval again and receives no leases`,
        };
      case "pending":
        return {
          outcome: "pending",
          state: "pending",
          publicKey,
          fingerprint,
          previousFingerprint: existing.fingerprint,
          keyChanged: false,
          grandfathered: false,
          reason: `runtime key ${fingerprint} is pending approval; it receives no leases`,
        };
    }
  }
  if (existing.publicKey === null && existing.legacyUnclaimed) {
    return {
      outcome: "grandfathered",
      state: "approved",
      publicKey,
      fingerprint,
      previousFingerprint: null,
      keyChanged: false,
      grandfathered: true,
      reason: `existing runtime approved once by upgrade grandfathering onto its first presented key ${fingerprint}`,
    };
  }
  return {
    outcome: "key-changed",
    state: "pending",
    publicKey,
    fingerprint,
    previousFingerprint: existing.fingerprint,
    keyChanged: true,
    grandfathered: false,
    reason: existing.fingerprint
      ? `runtime presented a new key ${fingerprint} (was ${existing.fingerprint}); it is pending and does not inherit the previous approval`
      : `runtime presented a new key ${fingerprint}; it is pending and does not inherit the previous approval`,
  };
}
