import assert from "node:assert/strict";
import test from "node:test";
import credentialVectors from "../../../crates/contracts/data/harness-credentials.vectors.json";
import vector from "../../../crates/contracts/data/project-vault.vectors.json";
import { CommandPayloads, RepositoryInput } from "./index";
import {
  PROJECT_VAULT_PATH_CASES,
  decryptProjectVaultFile,
  encryptProjectVaultFile,
  projectVaultAad,
  projectVaultPathError,
} from "./project-vault";

const vaultKey = credentialVectors.vaultKey;

test("the path rule allows a relative file and refuses everything that leaves the checkout", () => {
  for (const [path, allowed] of PROJECT_VAULT_PATH_CASES) {
    assert.equal(projectVaultPathError(path) === null, allowed, JSON.stringify(path));
  }
  assert.equal(projectVaultPathError("a".repeat(1025)), "That path is too long");
  assert.equal(projectVaultPathError(undefined), "A vault file needs a path");
});

test("the AAD names the project, the repository and the path", () => {
  assert.equal(projectVaultAad(vector.file), "autopilot.project-vault-file.v1\nproj_1\nrepo_1\n.env");
});

test("a file encrypts to the shared vector and opens to the same bytes", async () => {
  const bytes = new TextEncoder().encode(vector.plaintext);
  const sealed = await encryptProjectVaultFile(vaultKey, bytes, vector.file, { nonce: vector.nonce });
  assert.deepEqual(sealed, vector.ciphertext);
  assert.deepEqual(await decryptProjectVaultFile(vaultKey, sealed, vector.file), bytes);
});

test("binary content survives and a ciphertext moved to another path, repository or project does not open", async () => {
  const bytes = new Uint8Array([0, 159, 146, 150, 10, 255]);
  const file = { projectId: "proj_1", repoId: "repo_1", path: "certs/dev.p12" };
  const sealed = await encryptProjectVaultFile(vaultKey, bytes, file);
  assert.deepEqual(await decryptProjectVaultFile(vaultKey, sealed, file), bytes);
  for (const moved of [{ ...file, path: ".env" }, { ...file, repoId: "repo_2" }, { ...file, projectId: "proj_2" }]) {
    await assert.rejects(decryptProjectVaultFile(vaultKey, sealed, moved));
  }
});

test("a repository input carries the checkout it came from, and one without it still parses", () => {
  const parsed = RepositoryInput.parse({
    remoteUrl: "git@github.com:acme/app.git",
    localCheckout: { path: " /Users/me/app ", machineId: "m-1" },
  });
  assert.deepEqual(parsed.localCheckout, { path: "/Users/me/app", machineId: "m-1" });
  assert.equal(RepositoryInput.parse({ remoteUrl: "/Users/me/app" }).localCheckout, undefined);
  assert.equal(RepositoryInput.safeParse({ localCheckout: { path: "/x" } }).success, false);
});

test("the vault save command carries ciphertext and metadata only", () => {
  const payload = {
    projectId: "proj_1",
    repoId: "repo_1",
    path: ".env",
    ciphertext: vector.ciphertext,
    size: 27,
    sha256: "a".repeat(64),
    mode: 0o600,
  };
  assert.equal(CommandPayloads["project.vault.file.save"].safeParse(payload).success, true);
  assert.equal(CommandPayloads["project.vault.file.save"].safeParse({ ...payload, size: 256 * 1024 + 1 }).success, false);
  assert.equal(CommandPayloads["project.vault.file.save"].safeParse({ ...payload, mode: 0o1000 }).success, false);
  assert.deepEqual(Object.keys(CommandPayloads["project.vault.file.save"].shape).sort(), [
    "ciphertext",
    "mode",
    "path",
    "projectId",
    "repoId",
    "sha256",
    "size",
    "sourceMachineId",
  ]);
});

test("a rotation without project files still parses, as an older app sends it", () => {
  const rotate = CommandPayloads["harness.vault.rotate"];
  const base = { recoveryWrap: credentialVectors.recovery.wrap, recipients: [], credentials: [] };
  assert.equal(rotate.safeParse(base).success, true);
  assert.equal(rotate.safeParse({ ...base, projectFiles: [{ id: "pvf_1", ciphertext: vector.ciphertext }] }).success, true);
});
