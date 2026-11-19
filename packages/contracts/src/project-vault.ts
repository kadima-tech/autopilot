/*
 * The project vault: local configuration files a checkout needs but its
 * repository does not hold (`.env`, key files).
 *
 * The native app encrypts each file under the install vault key and uploads
 * ciphertext; the control plane stores it and hands it to approved runtimes in
 * a workstream lease; the worker decrypts it into the run's checkout. The
 * control plane never holds a plaintext file or the key.
 */

import { z } from "zod";
import {
  decryptHarnessCredential,
  encryptHarnessCredential,
  type CredentialCiphertext,
  type EncryptOptions,
} from "./harness-credentials";

/** The AAD's first line; the rest binds a ciphertext to one project, repository and path. */
export const PROJECT_VAULT_AAD = "autopilot.project-vault-file.v1";
export const PROJECT_VAULT_MAX_FILE_BYTES = 256 * 1024;
export const PROJECT_VAULT_MAX_TOTAL_BYTES = 4 * 1024 * 1024;
export const PROJECT_VAULT_MAX_FILES = 200;
export const PROJECT_VAULT_MAX_PATH = 1024;

/** A checkout of a repository on one computer; the control plane records the path and never opens it. */
export const LocalCheckoutInput = z.object({
  path: z.string().trim().min(1).max(4096),
  machineId: z.string().trim().min(1).max(80),
});
export type LocalCheckoutInput = z.infer<typeof LocalCheckoutInput>;

/** Which stored file a ciphertext belongs to. */
export interface ProjectVaultFileRef {
  projectId: string;
  repoId: string;
  /** Relative to the repository root, `/`-separated. */
  path: string;
}

/** A ciphertext moved to another project, repository or path fails to open. */
export function projectVaultAad(ref: ProjectVaultFileRef): string {
  return [PROJECT_VAULT_AAD, ref.projectId, ref.repoId, ref.path].join("\n");
}

/**
 * Paths and whether a vault file may be stored there, shared with the Rust
 * port's test so the two rules cannot drift.
 */
export const PROJECT_VAULT_PATH_CASES: Array<[path: string, allowed: boolean]> = [
  [".env", true],
  ["apps/web/.env.local", true],
  ["config/credentials.json", true],
  ["", false],
  ["/etc/passwd", false],
  ["C:/Users/me/.env", false],
  ["../.env", false],
  ["apps/../../.env", false],
  ["apps//.env", false],
  ["./.env", false],
  ["apps/.env/", false],
  [".git/config", false],
  ["sub/.git/hooks/pre-commit", false],
  [".GIT/config", false],
  [".autopilot/attachments/a.png", false],
  ["apps\\web\\.env", false],
  ["a\nb", false],
  [" .env", false],
];

/** Why `path` cannot hold a vault file, or null when it can. */
export function projectVaultPathError(path: unknown): string | null {
  if (typeof path !== "string" || !path) return "A vault file needs a path";
  if (path.length > PROJECT_VAULT_MAX_PATH) return "That path is too long";
  if (path !== path.trim()) return "A vault path cannot start or end with white space";
  if (/[\u0000-\u001f\u007f\\]/.test(path)) return "A vault path cannot contain a backslash or a control character";
  if (path.startsWith("/") || /^[A-Za-z]:/.test(path)) return "A vault path is relative to the repository, not absolute";
  const segments = path.split("/");
  if (segments.some((segment) => segment === "" || segment === "." || segment === "..")) {
    return "A vault path cannot contain empty, `.` or `..` segments";
  }
  if (segments.some((segment) => segment.toLowerCase() === ".git")) return "A vault file cannot live inside .git";
  if (segments[0]!.toLowerCase() === ".autopilot") return "A vault file cannot live inside .autopilot";
  return null;
}

/** Encrypt one file's bytes for the vault. The plaintext is the bytes as base64url, so a key file survives. */
export function encryptProjectVaultFile(
  vaultKey: string,
  bytes: Uint8Array,
  ref: ProjectVaultFileRef,
  options: Pick<EncryptOptions, "nonce"> = {},
): Promise<CredentialCiphertext> {
  return encryptHarnessCredential(vaultKey, Buffer.from(bytes).toString("base64url"), {
    ...options,
    aad: projectVaultAad(ref),
  });
}

/** Open one vault file for exactly the project, repository and path it was stored under. */
export async function decryptProjectVaultFile(
  vaultKey: string,
  ciphertext: CredentialCiphertext,
  ref: ProjectVaultFileRef,
): Promise<Uint8Array> {
  const encoded = await decryptHarnessCredential(vaultKey, ciphertext, projectVaultAad(ref));
  const bytes = Buffer.from(encoded, "base64url");
  if (bytes.toString("base64url") !== encoded) throw new Error("the vault file is not base64url");
  return new Uint8Array(bytes);
}

/** One vault file as a workstream lease carries it: ciphertext and where it goes. */
export interface LeaseProjectFile extends ProjectVaultFileRef {
  /** Unix permission bits (`0o600`). */
  mode: number;
  /** Hex SHA-256 of the plaintext bytes; the worker refuses a file that does not match. */
  sha256: string;
  ciphertext: CredentialCiphertext;
}

/** A stored vault file, as Settings lists it. Never ciphertext. */
export interface ProjectVaultFileView {
  id: string;
  repoId: string;
  repoName: string;
  path: string;
  size: number;
  sha256: string;
  mode: number;
  sourceMachineId: string | null;
  /** The computer the file was read from, by name; null when it is no longer known. */
  sourceComputer: string | null;
  createdAt: string;
  updatedAt: string;
}

/** Where a repository is checked out on someone's computer. */
export interface RepositoryLocalSource {
  repoId: string;
  machineId: string;
  /** The computer's name; null when no runtime or device with that machine id is known. */
  computerName: string | null;
  path: string;
}

/** A project's vault page, in one read. */
export interface ProjectVaultView {
  files: ProjectVaultFileView[];
  checkouts: RepositoryLocalSource[];
}

/** A vault file the native app re-encrypts during vault-key rotation. */
export interface VaultRotationProjectFile extends ProjectVaultFileRef {
  id: string;
  ciphertext: CredentialCiphertext;
}

/** A forge that can create a repository for the connected account, and under which owners. */
export interface RepositoryOwnersView {
  forges: Array<{
    forge: string;
    label: string;
    owners: string[];
    /** Why the owners could not be listed (no connection, re-authorisation needed). */
    error: string | null;
  }>;
}
