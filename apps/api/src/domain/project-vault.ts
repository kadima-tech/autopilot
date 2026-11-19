/*
 * The project vault and the local checkouts it is filled from.
 *
 * The control plane is a shelf here, as it is for harness credentials: the
 * native app reads a checkout on its own computer, encrypts the files the user
 * ticked, and uploads ciphertext. This module validates and stores those
 * envelopes and hands them to approved runtimes. It never opens a path that
 * belongs to someone's computer and never sees a plaintext file.
 */

import { existsSync } from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  PROJECT_VAULT_MAX_FILE_BYTES,
  PROJECT_VAULT_MAX_FILES,
  PROJECT_VAULT_MAX_TOTAL_BYTES,
  isCredentialCiphertext,
  projectVaultPathError,
  shortHostName,
  type LeaseProjectFile,
  type LocalCheckoutInput,
  type ProjectVaultFileView,
  type ProjectVaultView,
  type RepositoryLocalSource,
  type VaultRotationProjectFile,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { INSTALL_VAULT_ID, vaultAcceptsSecrets, type CredentialResult } from "./harness-credentials";
import { newId } from "./ids";
import { recordAudit } from "./settings-audit";

type Row = Record<string, any>;

/* ------------------------------------------------------------------ */
/* Local paths                                                         */
/* ------------------------------------------------------------------ */

/** Whether `value` names a folder on some computer's disk rather than a git remote. */
export function isLocalPath(value: string | null | undefined): boolean {
  const text = (value ?? "").trim();
  if (!text) return false;
  if (/^file:\/\//i.test(text)) return true;
  if (text.startsWith("/") || text === "~" || text.startsWith("~/")) return true;
  if (text === "." || text === ".." || text.startsWith("./") || text.startsWith("../")) return true;
  return /^[A-Za-z]:[\\/]/.test(text) || text.startsWith("\\\\");
}

/** `path` as the control plane's own filesystem would resolve it. */
function onThisDisk(value: string): string {
  const text = value.trim();
  if (/^file:\/\//i.test(text)) {
    try {
      return fileURLToPath(text);
    } catch {
      return text;
    }
  }
  if (text === "~" || text.startsWith("~/")) return path.join(homedir(), text.slice(1));
  return path.resolve(text);
}

/**
 * Why a local path cannot be used as a repository's source here, or null when
 * the control plane can see it (a single-machine install, a Conductor import).
 */
export function localPathRefusal(value: string): string | null {
  if (existsSync(onThisDisk(value))) return null;
  return (
    `That folder is on your Mac, not on the control plane: ${value.trim()} does not exist on the computer Autopilot's control plane runs on, so it cannot clone it. ` +
    "Add the repository by its remote URL, or choose the folder in the app, which reads the remote from the checkout and never sends the path as the remote."
  );
}

/* ------------------------------------------------------------------ */
/* Local sources                                                       */
/* ------------------------------------------------------------------ */

/** The name each known machine goes by: its worker's, else its app's. */
async function computerNames(db: Db): Promise<Map<string, string>> {
  const rows = await db.rows<Row>(
    `select machine_id, name, host, 0 as rank from runtimes where machine_id is not null
     union all
     select machine_id, name, host, 1 as rank from client_devices where machine_id is not null
     order by rank desc`,
  );
  const names = new Map<string, string>();
  for (const row of rows) {
    const name = (typeof row.name === "string" && row.name.trim()) || shortHostName(row.host);
    if (name) names.set(String(row.machine_id), name);
  }
  return names;
}

/** Record (or move) where a repository is checked out on one computer. */
export async function saveLocalSource(db: Db, repoId: string, checkout: LocalCheckoutInput): Promise<void> {
  await db.rows(
    `insert into repo_local_sources (repo_id, machine_id, path) values ($1,$2,$3)
     on conflict (repo_id, machine_id) do update set path = excluded.path, updated_at = now()`,
    [repoId, checkout.machineId, checkout.path],
  );
}

/** Every recorded checkout of these repositories, by repository. */
export async function localSourcesByRepo(db: Db, repoIds: string[]): Promise<Map<string, RepositoryLocalSource[]>> {
  const out = new Map<string, RepositoryLocalSource[]>();
  if (repoIds.length === 0) return out;
  const rows = await db.rows<Row>(
    `select repo_id, machine_id, path from repo_local_sources
      where repo_id in (${repoIds.map((_, index) => `$${index + 1}`).join(", ")})
      order by created_at asc, machine_id asc`,
    repoIds,
  );
  if (rows.length === 0) return out;
  const names = await computerNames(db);
  for (const row of rows) {
    const repoId = String(row.repo_id);
    const list = out.get(repoId) ?? [];
    list.push({
      repoId,
      machineId: String(row.machine_id),
      computerName: names.get(String(row.machine_id)) ?? null,
      path: String(row.path),
    });
    out.set(repoId, list);
  }
  return out;
}

/** The checkout of `repoId` on the computer `runtimeId` runs on, when the app recorded one. */
export async function localSeedFor(db: Db, runtimeId: string, repoId: string): Promise<string | null> {
  const row = await db.one<Row>(
    `select s.path from repo_local_sources s
       join runtimes rt on rt.machine_id = s.machine_id
      where s.repo_id = $1 and rt.id = $2`,
    [repoId, runtimeId],
  );
  return typeof row?.path === "string" && row.path ? row.path : null;
}

/* ------------------------------------------------------------------ */
/* Vault files                                                         */
/* ------------------------------------------------------------------ */

export interface SaveVaultFileInput {
  projectId: string;
  repoId: string;
  path: string;
  ciphertext: unknown;
  size: number;
  sha256: string;
  mode: number;
  sourceMachineId?: string;
}

function fileView(row: Row, names: Map<string, string>): ProjectVaultFileView {
  const machine = typeof row.source_machine === "string" && row.source_machine ? row.source_machine : null;
  return {
    id: String(row.id),
    repoId: String(row.repo_id),
    repoName: String(row.repo_name ?? row.repo_id),
    path: String(row.rel_path),
    size: Number(row.size ?? 0),
    sha256: String(row.sha256),
    mode: Number(row.mode ?? 0o600),
    sourceMachineId: machine,
    sourceComputer: machine ? (names.get(machine) ?? null) : null,
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
  };
}

const FILE_COLUMNS = `f.id, f.project_id, f.repo_id, r.name as repo_name, f.rel_path, f.size, f.sha256, f.mode,
                      f.source_machine, f.created_at, f.updated_at`;

/** Store one encrypted file, or replace the one at that path. */
export async function saveVaultFile(
  db: Db,
  input: SaveVaultFileInput,
): Promise<CredentialResult<{ file: ProjectVaultFileView }>> {
  const pathError = projectVaultPathError(input.path);
  if (pathError) return { ok: false, error: pathError };
  if (!isCredentialCiphertext(input.ciphertext)) {
    return { ok: false, error: "A vault file must be the native app's ciphertext envelope" };
  }
  if (!/^[0-9a-f]{64}$/.test(input.sha256)) {
    return { ok: false, error: "A vault file needs the SHA-256 of its contents as 64 lowercase hex digits" };
  }
  if (!Number.isInteger(input.size) || input.size < 1 || input.size > PROJECT_VAULT_MAX_FILE_BYTES) {
    return {
      ok: false,
      error: `A vault file holds between 1 byte and ${PROJECT_VAULT_MAX_FILE_BYTES / 1024} KB`,
    };
  }
  if (!Number.isInteger(input.mode) || input.mode < 0 || input.mode > 0o777) {
    return { ok: false, error: "A vault file's mode must be Unix permission bits" };
  }
  const repo = await db.one<Row>(`select id, name from repos where id = $1 and project_id = $2`, [
    input.repoId,
    input.projectId,
  ]);
  if (!repo) return { ok: false, error: "The repository does not belong to this project" };
  const gate = await vaultAcceptsSecrets(db);
  if (!gate.ok) return gate;

  const existing = await db.one<Row>(`select id from project_vault_files where repo_id = $1 and rel_path = $2`, [
    input.repoId,
    input.path,
  ]);
  const others = await db.one<Row>(
    `select count(*)::int as files, coalesce(sum(size), 0)::int as bytes
       from project_vault_files where repo_id = $1 and rel_path <> $2`,
    [input.repoId, input.path],
  );
  if (Number(others?.files ?? 0) + 1 > PROJECT_VAULT_MAX_FILES) {
    return { ok: false, error: `A repository's vault holds at most ${PROJECT_VAULT_MAX_FILES} files` };
  }
  if (Number(others?.bytes ?? 0) + input.size > PROJECT_VAULT_MAX_TOTAL_BYTES) {
    return {
      ok: false,
      error: `A repository's vault holds at most ${PROJECT_VAULT_MAX_TOTAL_BYTES / (1024 * 1024)} MB in total`,
    };
  }
  const first =
    !existing &&
    !(await db.one<Row>(
      `select 1 as present from project_vault_files f join repos r on r.id = f.repo_id where r.project_id = $1 limit 1`,
      [input.projectId],
    ));

  const id = existing?.id ? String(existing.id) : newId("pvf");
  const label = `${repo.name} · ${input.path}`;
  const detail = { projectId: input.projectId, repoId: input.repoId, path: input.path };
  await db.tx(async (inner) => {
    await inner.rows(
      `insert into project_vault_files
         (id, project_id, repo_id, rel_path, vault_id, ciphertext, size, sha256, mode, source_machine)
       values ($1,$2,$3,$4,$5,$6::jsonb,$7,$8,$9,$10)
       on conflict (repo_id, rel_path) do update
         set project_id = excluded.project_id, vault_id = excluded.vault_id, ciphertext = excluded.ciphertext,
             size = excluded.size, sha256 = excluded.sha256, mode = excluded.mode,
             source_machine = excluded.source_machine, updated_at = now()`,
      [
        id,
        input.projectId,
        input.repoId,
        input.path,
        INSTALL_VAULT_ID,
        JSON.stringify(input.ciphertext),
        input.size,
        input.sha256,
        input.mode,
        input.sourceMachineId?.trim() || null,
      ],
    );
    if (first) {
      await recordAudit(inner, {
        action: "project_vault.create",
        subjectKind: "vault",
        subjectId: input.projectId,
        subjectLabel: "Project vault",
        detail: { projectId: input.projectId },
      });
    }
    await recordAudit(inner, {
      action: existing ? "project_vault.file.replace" : "project_vault.file.save",
      subjectKind: "vault",
      subjectId: id,
      subjectLabel: label,
      detail,
    });
  });
  const saved = await db.one<Row>(
    `select ${FILE_COLUMNS} from project_vault_files f join repos r on r.id = f.repo_id where f.id = $1`,
    [id],
  );
  if (!saved) return { ok: false, error: "The vault file could not be read after saving" };
  return { ok: true, file: fileView(saved, await computerNames(db)) };
}

/** Delete one stored file. */
export async function removeVaultFile(
  db: Db,
  input: { projectId: string; fileId: string },
): Promise<CredentialResult<{ fileId: string }>> {
  const row = await db.one<Row>(
    `select f.id, f.repo_id, f.rel_path, r.name as repo_name
       from project_vault_files f join repos r on r.id = f.repo_id
      where f.id = $1 and r.project_id = $2`,
    [input.fileId, input.projectId],
  );
  if (!row) return { ok: false, error: "That vault file does not belong to this project" };
  await db.tx(async (inner) => {
    await inner.rows(`delete from project_vault_files where id = $1`, [input.fileId]);
    await recordAudit(inner, {
      action: "project_vault.file.remove",
      subjectKind: "vault",
      subjectId: input.fileId,
      subjectLabel: `${row.repo_name} · ${row.rel_path}`,
      detail: { projectId: input.projectId, repoId: String(row.repo_id), path: String(row.rel_path) },
    });
  });
  return { ok: true, fileId: input.fileId };
}

/** A project's vault page: its files (metadata only) and its repositories' checkouts. */
export async function getProjectVault(db: Db, projectId: string): Promise<ProjectVaultView> {
  const [rows, repos, names] = await Promise.all([
    db.rows<Row>(
      `select ${FILE_COLUMNS} from project_vault_files f join repos r on r.id = f.repo_id
        where r.project_id = $1 order by r.sort_order asc, r.created_at asc, f.rel_path asc`,
      [projectId],
    ),
    db.rows<Row>(`select id from repos where project_id = $1 order by sort_order asc, created_at asc`, [projectId]),
    computerNames(db),
  ]);
  const sources = await localSourcesByRepo(
    db,
    repos.map((repo) => String(repo.id)),
  );
  return {
    files: rows.map((row) => fileView(row, names)),
    checkouts: repos.flatMap((repo) => sources.get(String(repo.id)) ?? []),
  };
}

function ciphertextRows<T>(rows: Row[], map: (row: Row) => T): T[] {
  return rows.filter((row) => isCredentialCiphertext(row.ciphertext)).map(map);
}

/** A repository's vault files as a lease carries them. Each names the project it was encrypted under. */
export async function leaseProjectFiles(db: Db, repoId: string): Promise<LeaseProjectFile[]> {
  const rows = await db.rows<Row>(
    `select project_id, repo_id, rel_path, mode, sha256, ciphertext
       from project_vault_files where repo_id = $1 order by rel_path asc`,
    [repoId],
  );
  return ciphertextRows(rows, (row) => ({
    projectId: String(row.project_id),
    repoId: String(row.repo_id),
    path: String(row.rel_path),
    mode: Number(row.mode ?? 0o600),
    sha256: String(row.sha256),
    ciphertext: row.ciphertext,
  }));
}

/** Ciphertext only, for the one client action that re-encrypts the vault. */
export async function listRotationProjectFiles(db: Db): Promise<VaultRotationProjectFile[]> {
  const rows = await db.rows<Row>(
    `select id, project_id, repo_id, rel_path, ciphertext from project_vault_files order by id`,
  );
  return ciphertextRows(rows, (row) => ({
    id: String(row.id),
    projectId: String(row.project_id),
    repoId: String(row.repo_id),
    path: String(row.rel_path),
    ciphertext: row.ciphertext,
  }));
}
