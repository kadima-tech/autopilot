/*
 * The credential vault's Settings view.
 *
 * This is the one screen where the operator sees every stored credential and
 * every device that holds a wrapped copy of the vault key. It is deliberately
 * metadata only: a credential value never appears in a response, a device row
 * shows only the public identity, and the rotation read carries ciphertext so
 * the native app can re-encrypt it locally.
 *
 * The contracts are shared so the API, the native client and their tests agree
 * about what "last used", "approved" and "rotation" mean.
 */

import type { RUNTIME_APPROVAL_STATES } from "./runtime-identity";
import type {
  CredentialCiphertext,
  HarnessCredentialKind,
  VaultView,
} from "./harness-credentials";
import type { RecoveryWrap } from "./harness-credentials";
import type { SealedBoxEnvelope } from "./harness-credentials";
import type { ComputerView } from "./computers";
import type { VaultRotationProjectFile } from "./project-vault";

/** Where a client device sits in the approval lifecycle, as a runtime does. */
export type ClientDeviceApprovalState = (typeof RUNTIME_APPROVAL_STATES)[number];

/**
 * One stored credential, without its value or ciphertext.
 *
 * `profiles` is a list because a credential kind can be attached to more than
 * one harness profile. Rotating the value updates every profile that shares the
 * row; the Settings screen lists them so the operator can see the blast radius
 * before replacing it.
 */
export interface HarnessCredentialView {
  id: string;
  kind: HarnessCredentialKind;
  envVar: string;
  /** What the form calls it, from `HARNESS_CREDENTIAL_SPECS`. */
  label: string;
  harnessId: string;
  harnessName: string;
  profiles: CredentialProfileRef[];
  createdAt: string;
  updatedAt: string;
  /** The last lease that carried this credential; null until one does. */
  lastUsedAt: string | null;
}

export interface CredentialProfileRef {
  id: string;
  name: string;
}

/**
 * One device that may hold a wrapped vault key.
 *
 * Runtimes and client devices both appear here. The screen groups them only
 * for display; the id and fingerprint are the identity a human compares.
 */
export interface VaultDeviceView {
  kind: "runtime" | "device";
  id: string;
  name: string;
  host: string | null;
  os: string | null;
  arch: string | null;
  /** `machineIdFromRaw` of the OS hardware id; groups keys into one computer. */
  machineId: string | null;
  publicKey: string | null;
  fingerprint: string | null;
  approvalState: ClientDeviceApprovalState;
  approvedBy: string | null;
  approvedAt: string | null;
  removedAt: string | null;
  /** The runtime's socket state; a client device is online while it reports. */
  online: boolean;
  lastSeen: string | null;
  createdAt: string;
  /** Whether the current vault has a wrapped copy for this exact key. */
  wrapped: boolean;
}

/** One approval, revocation or rotation, with who did it and when. */
export interface VaultAuditEntry {
  id: string;
  /** `runtime.approve`, `runtime.reject`, `runtime.revoke`, `device.approve`,
   * `device.reject`, `device.revoke`, `credential.rotate`, `vault.rotate`,
   * `broker.account.*`, `broker.mint`. */
  action: string;
  subjectKind: "runtime" | "device" | "credential" | "vault" | "broker" | "investigation_target" | "investigation_rule" | "project";
  subjectId: string;
  subjectLabel: string;
  actorId: string;
  detail: Record<string, unknown>;
  createdAt: string;
}

/** The whole Settings screen, in one read. */
export interface VaultSettingsView {
  vault: VaultView | null;
  credentials: HarnessCredentialView[];
  devices: VaultDeviceView[];
  /** `devices` grouped by machine; what the Settings screen lists. */
  computers: ComputerView[];
  audit: VaultAuditEntry[];
}

/** A credential the native app may re-encrypt during vault-key rotation. */
export interface VaultRotationCredential {
  id: string;
  profileId: string;
  profileName: string;
  harnessId: string;
  harnessName: string;
  kind: HarnessCredentialKind;
  ciphertext: CredentialCiphertext;
}

/**
 * The rotation read: ciphertext only. The route exists solely for the one
 * client action that re-encrypts every credential under a new vault key.
 */
export interface VaultRotationView {
  credentials: VaultRotationCredential[];
  /**
   * Broker refresh-token ciphertexts under the same vault key. They must be
   * re-encrypted in the same rotation or the broker loses the lineage.
   */
  brokerAccounts: Array<{
    id: string;
    harnessId: string;
    displayName: string;
    ciphertext: CredentialCiphertext;
  }>;
  /** Environment access credentials under the same vault key; re-encrypted in the same rotation. */
  accessGrants: Array<{
    id: string;
    ciphertext: CredentialCiphertext;
  }>;
  /** Project vault files, each re-encrypted under its own `projectVaultAad`. */
  projectFiles: VaultRotationProjectFile[];
  recipients: Array<{
    kind: "runtime" | "device";
    id: string;
    fingerprint: string | null;
  }>;
}

/** One credential's replacement ciphertext, keyed by its stable row id. */
export interface RotatedCredential {
  id: string;
  ciphertext: CredentialCiphertext;
}

/**
 * Rotate the vault key in one atomic write.
 *
 * The control plane receives the new recovery wrap, a sealed copy for every
 * remaining approved device and the re-encrypted credentials. It never sees a
 * vault key or a plaintext value; it only validates and stores the envelopes.
 */
export interface VaultRotationInput {
  recoveryWrap: RecoveryWrap;
  recipients: Array<{
    kind: "runtime" | "device";
    id: string;
    fingerprint: string | null;
    envelope: SealedBoxEnvelope;
  }>;
  credentials: RotatedCredential[];
  /** Refreshed ciphertext for every live broker account, keyed by account id. */
  brokerAccounts?: RotatedCredential[];
  /** Refreshed ciphertext for every stored environment access credential, keyed by grant id. */
  accessGrants?: RotatedCredential[];
  /** Refreshed ciphertext for every project vault file, keyed by file id. */
  projectFiles?: RotatedCredential[];
}
