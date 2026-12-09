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
type CredentialCiphertext
} from "./harness-credentials";
export const PROJECT_VAULT_MAX_FILE_BYTES = 256 * 1024;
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
