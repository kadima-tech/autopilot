import {
  brokerProviderDefaults,
  normalizeRuntimePublicKey,
  projectNoteTitle,
  runtimeFingerprint,
  subscriptionHarnessName,
  type CredentialCiphertext,
  type ProjectNoteView,
  type SealedBoxEnvelope,
  type VaultRotationProjectFile,
} from "@autopilot/contracts";
import type { ChatRef } from "@autopilot/contracts";
import type { Db } from "../db";
import type { ChatEngine } from "./chat/engine";
import { pendingView } from "./chat/pending";
import { latestTurn } from "./chat/turn-store";
import { newId } from "./ids";
import { getProjectNoteView } from "./project-notes";
import type { RepoManager } from "./repo-manager";
import type { EventStore } from "./store";

/** A stored chat message as a test reads it. */
export interface StoredChatMessage {
  eventType: string;
  role: "user" | "agent" | "system";
  text: string;
  turnId: string | null;
  delivery: { mode: string; sentAt: string } | null;
  author: string | null;
  attachments: Array<{ id?: string; name?: string }> | null;
  /** False for a streamed draft the agent replaced. */
  final: boolean;
}

export type StoredChat = Awaited<ReturnType<typeof storedChat>>;

/**
 * What a chat holds in its tables: its waiting messages, newest turn, harness
 * choice, stored messages and agent-thread lines (a workstream stores a PM's
 * question as a user message naming its thread). Chat pages are read by the
 * Rust server (`apps/server/src/domain/chat.rs`), so tests of what still runs
 * here read these instead.
 */
export async function storedChat(db: Db, engine: ChatEngine, ref: ChatRef) {
  const latest = await latestTurn(db, ref.surface, ref.id);
  const rows = await db.rows<Record<string, any>>(
    `select type, turn_id, payload from events where chat_surface = $1 and chat_id = $2 order by seq`,
    [ref.surface, ref.id],
  );
  const thread = (row: Record<string, any>) => (row.type === "agent.thread" ? row.payload : row.type === "user.message" ? row.payload.agentThread : null);
  const messages: StoredChatMessage[] = rows
    .filter((row) => (row.type === "user.message" || row.type === "agent.message") && !thread(row))
    .map((row) => ({
      eventType: String(row.type),
      role: row.type === "agent.message" ? "agent" : row.payload.origin === "system" ? "system" : "user",
      text: String(row.payload.text ?? ""),
      turnId: row.turn_id ?? null,
      delivery: row.payload.delivery ?? null,
      author: row.payload.from?.name ?? null,
      attachments: Array.isArray(row.payload.attachments) ? row.payload.attachments : null,
      final: row.payload.final !== false,
    }));
  return {
    pending: (await engine.pending.list(ref)).map(pendingView),
    turn: latest ? { id: String(latest.id), status: latest.status === "leased" ? "running" : String(latest.status) } : null,
    harness: await engine.harnessChoice(ref),
    messages,
    threads: rows.flatMap((row) => {
      const ref = thread(row);
      return ref ? [{ threadId: String(ref.threadId), exchangeId: String(ref.exchangeId) }] : [];
    }),
  };
}

/** Enough of RepoManager to create and prepare a task; nothing touches git or the disk. */
export function fakeRepos(root = "/tmp/autopilot-test"): RepoManager {
  return {
    prepareMirror: async () => `${root}/repo.git`,
    hasRef: async () => true,
    createBranch: async () => {},
    revParse: async () => "0".repeat(40),
    homePath: (workstreamId: string) => `${root}/${workstreamId}`,
    fetchBase: async () => ({ ref: "refs/heads/main" }),
  } as unknown as RepoManager;
}

/*
 * The tool library's rows, read and written in SQL. Its routes are the Rust
 * server's (apps/server/src/domain/tools.rs); this API only seeds the catalog
 * and resolves grants into leases, so tests set grants up the way those
 * routes store them.
 */

type Row = Record<string, any>;

export interface StoredToolGrant {
  id: string;
  scopeKind: string;
  scopeId: string;
  version: number;
  revokedAt: string | null;
}

/** A tool definition by key, with its stored grants (revoked ones included). */
export async function storedTool(db: Db, key: string) {
  const tool = await db.one<Row>(`select id, current_version from tool_definitions where key = $1`, [key]);
  if (!tool) throw new Error(`no tool ${key}`);
  const grants = await db.rows<Row>(
    `select id, scope_kind, scope_id, version, revoked_at from tool_grants where tool_id = $1 order by scope_kind, scope_id`,
    [tool.id],
  );
  const versions = await db.one<Row>(`select count(*)::int as n from tool_versions where tool_id = $1`, [tool.id]);
  return {
    id: String(tool.id),
    currentVersion: Number(tool.current_version),
    versions: Number(versions?.n ?? 0),
    grants: grants.map(
      (row): StoredToolGrant => ({
        id: String(row.id),
        scopeKind: String(row.scope_kind),
        scopeId: String(row.scope_id),
        version: Number(row.version),
        revokedAt: row.revoked_at ? String(row.revoked_at) : null,
      }),
    ),
  };
}

/** A tool's live grants as `scopeKind:scopeId`, sorted. */
export async function liveToolGrants(db: Db, key: string): Promise<string[]> {
  const tool = await storedTool(db, key);
  return tool.grants.filter((grant) => !grant.revokedAt).map((grant) => `${grant.scopeKind}:${grant.scopeId}`).sort();
}

/** Grant (or re-grant) a tool to a role or project, at its current version unless one is given. */
export async function grantTool(db: Db, key: string, scopeKind: "role" | "project", scopeId: string, version?: number) {
  const tool = await storedTool(db, key);
  await db.rows(
    `insert into tool_grants (id, tool_id, version, scope_kind, scope_id) values ($1, $2, $3, $4, $5)
     on conflict (tool_id, scope_kind, scope_id) do update
       set version = excluded.version, revoked_at = null, revoked_by = null, updated_at = now()`,
    [newId("toolg"), tool.id, version ?? tool.currentVersion, scopeKind, scopeId],
  );
}

export async function revokeToolGrant(db: Db, grantId: string) {
  await db.rows(`update tool_grants set revoked_at = now(), revoked_by = 'local-user', updated_at = now() where id = $1`, [grantId]);
}

/** A new version of a tool's definition; existing grants stay on the version they name. */
export async function addToolVersion(db: Db, key: string, change: { name: string; description: string }) {
  const tool = await storedTool(db, key);
  const current = await db.one<Row>(`select permission, parameters, secret_ref from tool_definitions where id = $1`, [tool.id]);
  const version = tool.currentVersion + 1;
  await db.rows(
    `insert into tool_versions (id, tool_id, version, name, description, permission, parameters, secret_ref)
     values ($1, $2, $3, $4, $5, $6, $7::jsonb, $8)`,
    [newId("toolv"), tool.id, version, change.name, change.description, current?.permission, JSON.stringify(current?.parameters ?? []), current?.secret_ref ?? null],
  );
  await db.rows(
    `update tool_definitions set name = $2, description = $3, current_version = $4, updated_at = now() where id = $1`,
    [tool.id, change.name, change.description, version],
  );
}

/*
 * Client devices, stored as the Rust server's `device.register` and device
 * routes store them (apps/server/src/domain/client_devices.rs). This API only
 * reads them, to seal the vault key for an approved one.
 */

let devices = 0;

export async function storeClientDevice(
  db: Db,
  input: { name: string; publicKey: string; host?: string; os?: string; arch?: string; machineId?: string },
): Promise<string> {
  const publicKey = normalizeRuntimePublicKey(input.publicKey);
  const fingerprint = publicKey ? runtimeFingerprint(publicKey) : null;
  if (!publicKey || !fingerprint) throw new Error("not an X25519 public key");
  const id = `cdev_test${++devices}`;
  await db.rows(
    `insert into client_devices (id, name, host, os, arch, machine_id, public_key, fingerprint, approval_state, last_seen)
     values ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', now())`,
    [id, input.name, input.host ?? null, input.os ?? null, input.arch ?? null, input.machineId ?? null, publicKey, fingerprint],
  );
  return id;
}

/**
 * The operator's decision about a runtime or a client device, as the Rust
 * server's approvals store it (apps/server/src/domain/approvals.rs). A
 * refused or removed key loses its wrapped copy of the vault key.
 */
export async function decideApproval(db: Db, kind: "runtime" | "device", id: string, state: "approved" | "rejected" | "removed") {
  const table = kind === "runtime" ? "runtimes" : "client_devices";
  const runtimeOnly = kind === "runtime" ? ", legacy_unclaimed = false" : "";
  if (state === "approved") {
    await db.rows(
      `update ${table} set approval_state = 'approved', approved_by = 'local-user', approved_at = now(), rejected_at = null, removed_at = null
         ${kind === "runtime" ? ", key_changed_at = null" : ""}${runtimeOnly} where id = $1`,
      [id],
    );
    return;
  }
  const at = state === "rejected" ? "rejected_at = now()" : "removed_at = now()";
  await db.rows(`update ${table} set approval_state = $2, approved_by = null, approved_at = null, ${at}${runtimeOnly} where id = $1`, [id, state]);
  await db.rows(`delete from credential_vault_recipients where recipient_kind = $1 and recipient_id = $2`, [kind, id]);
}

/*
 * Project notes, stored as the Rust server's note commands store them
 * (apps/server/src/domain/project_notes.rs). This API still promotes and
 * refines notes, and the MCP endpoint and planning read them.
 */

let notes = 0;

export async function storeProjectNote(
  db: Db,
  input: { projectId?: string; title?: string; body?: string; status?: "raw" | "shaping" | "archived"; archivedFrom?: "raw" | "shaping" } = {},
): Promise<ProjectNoteView> {
  const projectId = input.projectId ?? "p1";
  const title = input.title ?? "Onboarding idea";
  const body = input.body ?? "Make the first run feel obvious.";
  const id = `pnote_test${String(++notes).padStart(5, "0")}`;
  const status = input.status ?? "raw";
  await db.rows(
    `insert into project_notes (id, project_id, title, body, status, archived_from, archived_at)
     values ($1, $2, $3, $4, $5, $6, case when $5 = 'archived' then now() end)`,
    [id, projectId, projectNoteTitle(title, body), body, status, status === "archived" ? (input.archivedFrom ?? "raw") : null],
  );
  const note = await getProjectNoteView(db, projectId, id);
  if (!note) throw new Error("the note was not stored");
  return note;
}

/*
 * Settings › Access, written as the Rust server's investigation routes write
 * it (apps/server/src/domain/investigations.rs). This API still runs the
 * agent's investigation tool, which reads these rows.
 */

export async function addInvestigationRule(
  db: Db,
  rule: { level: "user" | "project" | "computer"; behavior: "allow" | "ask" | "deny"; pattern: string; projectId?: string | null; runtimeId?: string | null },
): Promise<string> {
  const id = newId("irl");
  await db.rows(
    `insert into investigation_rules (id, level, behavior, pattern, project_id, runtime_id, origin_runtime_id, source, created_by)
     values ($1, $2, $3, $4, $5, $6, $6, 'settings', 'local-user')`,
    [id, rule.level, rule.behavior, rule.pattern, rule.projectId ?? null, rule.runtimeId ?? null],
  );
  return id;
}

/** A target's reach, or its revocation (the next read asks again). */
export async function setInvestigationTarget(db: Db, id: string, change: { reach: "computer" | "project" } | "revoked") {
  if (change === "revoked") await db.rows(`update investigation_targets set state = 'revoked', revoked_at = now() where id = $1`, [id]);
  else await db.rows(`update investigation_targets set reach = $2 where id = $1`, [id, change.reach]);
}

export async function setInvestigationMode(db: Db, projectId: string, mode: "ask" | "acceptReads" | "bypass") {
  await db.rows(
    `update projects set configuration = coalesce(configuration, '{}'::jsonb) || jsonb_build_object('investigateMode', $2::text), updated_at = now() where id = $1`,
    [projectId, mode],
  );
}

/** Every project vault file's ciphertext, as the Rust server's rotation read lists them (apps/server/src/domain/project_vault.rs). */
export async function storedVaultFiles(db: Db): Promise<VaultRotationProjectFile[]> {
  const rows = await db.rows<Row>(`select id, project_id, repo_id, rel_path, ciphertext from project_vault_files order by id`);
  return rows.map((row) => ({
    id: String(row.id),
    projectId: String(row.project_id),
    repoId: String(row.repo_id),
    path: String(row.rel_path),
    ciphertext: row.ciphertext,
  }));
}

/*
 * Subscription accounts and the broker's sealed vault key, stored as the Rust
 * server's broker routes store them (apps/server/src/domain/credential_broker.rs).
 * This API still mints, refreshes and bills with them.
 */

export async function sealBrokerVaultKey(db: Db, envelope: SealedBoxEnvelope): Promise<void> {
  await db.rows(
    `insert into broker_vault_keys (id, envelope) values ('broker_install', $1::jsonb)
     on conflict (id) do update set envelope = excluded.envelope, updated_at = now()`,
    [JSON.stringify(envelope)],
  );
}

/** A newly connected account with its harness's default OAuth client; returns its id. */
export async function storeBrokerAccount(
  db: Db,
  input: { harnessId: string; accountId: string; ciphertext: CredentialCiphertext; displayName?: string; planType?: string; profileId?: string },
): Promise<string> {
  const id = newId("bracct");
  const defaults = brokerProviderDefaults(input.harnessId);
  await db.rows(
    `insert into broker_accounts
       (id, harness_id, display_name, account_id, plan_type, vault_id, ciphertext, token_endpoint, client_id, oauth_scope, profile_id)
     values ($1,$2,$3,$4,$5,'vault_install',$6::jsonb,$7,$8,$9,$10)`,
    [
      id,
      input.harnessId,
      input.displayName ?? `${subscriptionHarnessName(input.harnessId)} account`,
      input.accountId,
      input.planType ?? null,
      JSON.stringify(input.ciphertext),
      defaults?.tokenEndpoint ?? "",
      defaults?.clientId ?? "",
      defaults?.scope ?? null,
      input.profileId ?? null,
    ],
  );
  return id;
}

/** Revoke an account: its refresh lineage ends and its ciphertext is destroyed. */
export async function revokeBrokerAccount(db: Db, id: string): Promise<void> {
  await db.rows(
    `update broker_accounts
        set status = 'revoked', status_reason = 'revoked', revoked_at = now(),
            ciphertext = null, access_ciphertext = null, access_expires_at = null,
            generation = generation + 1, updated_at = now()
      where id = $1`,
    [id],
  );
  await db.rows(`delete from broker_refresh_leases where account_id = $1`, [id]);
  await db.rows(
    `update broker_refresh_attempts set outcome = 'abandoned', committed_at = now() where account_id = $1 and outcome = 'in_flight'`,
    [id],
  );
}

/**
 * A pending tool approval as the Rust server's `POST /api/agent/tools/approval`
 * stores it: the row, and its card in the asking conversation (a workstream,
 * a design review or a planning chat).
 */
export async function storePendingToolApproval(
  db: Db,
  store: EventStore,
  input: {
    runId: string;
    command: string;
    rule: string | null;
    workstreamId?: string;
    reviewId?: string;
    taskId?: string;
    chat?: { surface: "planning" | "breakout" | "canvas"; id: string; projectId: string };
    alwaysAsk?: boolean;
    operation?: string;
  },
): Promise<string> {
  const approvalId = newId("apv");
  const scope: Record<string, unknown> = {
    tool: "Bash",
    rule: input.rule,
    input: { command: input.command },
    ...(input.alwaysAsk ? { alwaysAsk: true, operation: input.operation } : {}),
  };
  await db.rows(
    `insert into approvals (id, workstream_id, review_id, task_id, run_id, action, scope, status)
     values ($1,$2,$3,$4,$5,'tool',$6::jsonb,'pending')`,
    [approvalId, input.workstreamId ?? null, input.reviewId ?? null, input.taskId ?? null, input.runId, JSON.stringify(input.chat ? { ...scope, chat: input.chat } : scope)],
  );
  const payload = { approvalId, runId: input.runId, action: "tool", title: `Run \`${input.command}\``, detail: input.command, severity: "normal" as const, scope };
  if (input.workstreamId) await store.append(input.workstreamId, [{ type: "approval.requested", payload }], "worker");
  else if (input.chat) await store.appendChat({ surface: input.chat.surface, id: input.chat.id }, input.runId, "approval.requested", payload, { actorId: "worker" });
  else if (input.reviewId) await store.appendChat({ surface: "design", id: input.reviewId }, input.runId, "approval.requested", payload, { actorId: "worker" });
  return approvalId;
}

/** A tool approval's decision as the harness hook reads it from the Rust server. */
export async function toolApprovalDecision(db: Db, approvalId: string): Promise<{ decision: "allow" | "deny" | "pending"; note: string | null }> {
  const row = await db.one<{ status: string; note: string | null }>(`select status, note from approvals where id = $1`, [approvalId]);
  const decision = row?.status === "approved" ? "allow" : row?.status === "denied" ? "deny" : "pending";
  return { decision, note: row?.note ?? null };
}
