import { randomUUID } from "node:crypto";
import type { LeaseGitForgeWorkspace, LeaseGitMirror, SealedBoxEnvelope, WorkspaceCheckout } from "@autopilot/contracts";
import type { Db } from "../db";
import { fixedWorkspaceMode, type UnpushedWork, type WorkspaceMode } from "./forge-workspace";
import { sameToken, type GitGrant } from "./git-http";
import { baseRefFor, type RepoManager } from "./repo-manager";

/**
 * "Prepare a checkout of this workstream on this runtime": where a Verify step
 * runs, and what that runtime needs to have the workstream's checkout there.
 *
 * One seam, chosen by a setting (`AUTOPILOT_CHECKOUT_PROVISIONER`, default
 * `local`). The local provisioner uses the checkout the computer that ran the
 * work already has, and otherwise has another online computer prepare one
 * from the branch under a checkout lease. Another kind of runtime (a MicroVM,
 * say) is a new `CheckoutProvisioner` registered under its own kind, and the
 * setting names it; the Verify call site does not change.
 */

/** How long a playbook command may run before the request gives up; the worker kills it first. A checkout lease lasts as long. */
export const WORKSPACE_EXEC_TIMEOUT_MS = 15 * 60 * 1000;

/** Where a Verify step ran, or why it did not. */
export type VerifyState =
  | "existing"
  | "prepared"
  | "no_checkout"
  | "credential_unavailable"
  | "stale"
  | "skipped"
  | "unsupported"
  | "error";

/** A connected, approved runtime as the hub sees it. */
export interface VerifyRuntime {
  runtimeId: string;
  name: string;
  /** `shared` sees the control plane's data directory; `git` keeps its own checkouts. */
  transport: "shared" | "git";
  /** It takes forge-workspace leases. */
  forgeWorkspace: boolean;
  /** It advertised `capabilities.checkoutOnDemand`: it can prepare a checkout for `workspace.exec`. */
  checkoutOnDemand: boolean;
  publicKey: string | null;
}

/** What is known about a workstream's checkout, read once for a Verify step. */
export interface CheckoutRequest {
  workstreamId: string;
  branch: string;
  baseBranch: string;
  /** Where the branch lives; null before a run claimed the workstream. */
  mode: WorkspaceMode | null;
  repo: { id: string; remoteUrl: string | null } | null;
  /** The branch tip Autopilot recorded: the forge head the last run pushed, or the mirror's branch. */
  recordedHead: string | null;
  /** The mirror ref holding the base, for a mirror checkout. */
  mirrorBaseRef: string | null;
  /** The runtime that ran the workstream last; it holds the checkout. */
  lastRuntimeId: string | null;
  /** Commits one computer holds that never reached the remote. */
  unpushed: UnpushedWork | null;
  /** Runtime names, including offline ones, for what the reviewer reads. */
  names: Record<string, string>;
  /** The control plane's own checkout, which a `shared` runtime sees. */
  sharedPath: string;
}

export type CheckoutPlan =
  | {
      ok: true;
      runtimeId: string;
      runtimeName: string;
      /** The checkout's path on a runtime that shares the control plane's disk. */
      workspace?: string;
      /** Present when the runtime must prepare the checkout first. */
      checkout?: WorkspaceCheckout;
      /** End the checkout lease; called once the step has an answer. */
      release(): void;
    }
  | { ok: false; state: VerifyState; detail: string };

export interface CheckoutProvisioner {
  readonly kind: string;
  plan(request: CheckoutRequest, runtimes: VerifyRuntime[], ttlMs: number): Promise<CheckoutPlan>;
}

/** What a provisioner may use from the control plane. */
export interface ProvisionerContext {
  leases: CheckoutLeases;
  /** The repository's forge credential sealed to one runtime key; null when there is none to seal. */
  sealForgeAccess(remoteUrl: string, publicKey: string | null): Promise<SealedBoxEnvelope | null>;
}

/* ------------------------------------------------------------------ */
/* Checkout leases                                                     */
/* ------------------------------------------------------------------ */

/**
 * A lease for preparing one checkout: one runtime, one workstream, one
 * request, until `expiresAt` or until the step answers, whichever is first.
 * Its token reads the branch and base from the control plane's git endpoint
 * and can never push.
 */
export interface CheckoutLease {
  id: string;
  token: string;
  runtimeId: string;
  workstreamId: string;
  repoId: string;
  readRefs: string[];
  expiresAt: number;
}

export class CheckoutLeases {
  private leases = new Map<string, CheckoutLease>();

  open(input: { runtimeId: string; workstreamId: string; repoId: string; readRefs: string[]; ttlMs: number }, now = Date.now()): CheckoutLease {
    this.prune(now);
    const lease: CheckoutLease = {
      id: `co_${randomUUID()}`,
      token: randomUUID(),
      runtimeId: input.runtimeId,
      workstreamId: input.workstreamId,
      repoId: input.repoId,
      readRefs: input.readRefs,
      expiresAt: now + input.ttlMs,
    };
    this.leases.set(lease.id, lease);
    return lease;
  }

  end(id: string) {
    this.leases.delete(id);
  }

  /** Every lease a runtime holds now; a disconnected runtime's are ended with it. */
  heldBy(runtimeId: string): CheckoutLease[] {
    return [...this.leases.values()].filter((lease) => lease.runtimeId === runtimeId);
  }

  /** A read-only grant for a held, unexpired checkout lease's token; null otherwise. */
  authorizeGit(token: string, repoId: string, now = Date.now()): GitGrant | null {
    for (const lease of this.leases.values()) {
      if (!sameToken(lease.token, token)) continue;
      if (lease.repoId !== repoId || lease.expiresAt <= now) return null;
      return {
        repoId,
        runId: lease.id,
        branchRef: lease.readRefs[0] ?? "",
        readRefs: lease.readRefs,
        pushRef: verifyPushRef(lease.id),
        readOnly: true,
      };
    }
    return null;
  }

  private prune(now: number) {
    for (const [id, lease] of this.leases) if (lease.expiresAt <= now) this.leases.delete(id);
  }
}

/** A ref no checkout lease can write: the mirror block names one, the grant refuses every push. */
function verifyPushRef(leaseId: string): string {
  return `refs/autopilot/verify/${leaseId}`;
}

/* ------------------------------------------------------------------ */
/* What the reviewer reads                                             */
/* ------------------------------------------------------------------ */

const short = (sha: string) => sha.slice(0, 7);

/** Why nothing ran while another computer holds commits the remote does not have. */
export function unpushedElsewhereDetail(holder: string, sha: string): string {
  return `${holder} holds commits of this work that never reached the remote (${short(sha)}), and it is offline. Any other computer would run the branch without them, so nothing ran. Bring ${holder} back online, or discard those commits on the work first.`;
}

/** Why an older worker cannot run the step. */
export function unsupportedWorkerDetail(runtime: string, holder: string | null): string {
  const where = holder ? `${holder}, which ran this work, is offline` : "no online computer has this work's checkout";
  return `${where}, and ${runtime} runs an older worker that cannot prepare a checkout. Update the worker on ${runtime} and try again.`;
}

/** Why no forge credential reached the runtime. */
export function credentialUnavailableDetail(runtime: string, remoteUrl: string): string {
  return `The control plane has no forge credential it can seal to ${runtime} for ${remoteUrl}, so the branch cannot be fetched there. Connect the forge with an account that can read the repository, check ${runtime} is approved, then try again.`;
}

/* ------------------------------------------------------------------ */
/* The local provisioner                                               */
/* ------------------------------------------------------------------ */

export class LocalCheckoutProvisioner implements CheckoutProvisioner {
  readonly kind = "local";

  constructor(private readonly ctx: ProvisionerContext) {}

  async plan(request: CheckoutRequest, runtimes: VerifyRuntime[], ttlMs: number): Promise<CheckoutPlan> {
    const name = (id: string) => runtimes.find((runtime) => runtime.runtimeId === id)?.name ?? request.names[id] ?? id;
    const find = (id: string | null) => (id ? runtimes.find((runtime) => runtime.runtimeId === id) : undefined);
    const existing = (runtime: VerifyRuntime): CheckoutPlan => ({
      ok: true,
      runtimeId: runtime.runtimeId,
      runtimeName: runtime.name,
      ...(runtime.transport === "shared" ? { workspace: request.sharedPath } : {}),
      release: () => undefined,
    });

    // Commits only one computer has: run there, or not at all.
    if (request.unpushed) {
      const holder = find(request.unpushed.runtimeId);
      if (holder) return existing(holder);
      return { ok: false, state: "stale", detail: unpushedElsewhereDetail(name(request.unpushed.runtimeId), request.unpushed.sha) };
    }
    // The computer that ran it last has the checkout. A forge branch is never
    // in the control plane's checkout, so a shared runtime holds none of it.
    const last = find(request.lastRuntimeId);
    if (last && (request.mode !== "forge" || last.transport === "git")) return existing(last);
    if (request.mode !== "forge") {
      const shared = runtimes.find((runtime) => runtime.transport === "shared");
      if (shared) return existing(shared);
    }

    // Another computer prepares the checkout from the branch.
    if (!runtimes.length) return { ok: false, state: "no_checkout", detail: "No computer is online, so there is no checkout to run this in." };
    if (!request.repo || !request.mode) {
      return { ok: false, state: "no_checkout", detail: "This work has no checkout yet: no run has prepared its branch." };
    }
    if (!request.recordedHead) {
      return {
        ok: false,
        state: "no_checkout",
        detail: `${request.branch} has no recorded commit on the remote yet, so no other computer can prepare it. Run Verify on the computer that ran the work.`,
      };
    }
    const able = runtimes.filter((runtime) => runtime.transport === "git" && (request.mode !== "forge" || runtime.forgeWorkspace));
    if (!able.length) {
      return {
        ok: false,
        state: "no_checkout",
        detail: "None of the online computers keeps its own checkout, so none can prepare this work's branch.",
      };
    }
    const runtime = able.find((candidate) => candidate.checkoutOnDemand);
    if (!runtime) {
      return {
        ok: false,
        state: "unsupported",
        detail: unsupportedWorkerDetail(able[0]!.name, request.lastRuntimeId ? name(request.lastRuntimeId) : null),
      };
    }
    const repo = request.repo;
    const branchRef = `refs/heads/${request.branch}`;
    const lease = this.ctx.leases.open({
      runtimeId: runtime.runtimeId,
      workstreamId: request.workstreamId,
      repoId: repo.id,
      readRefs: [branchRef, ...(request.mirrorBaseRef ? [request.mirrorBaseRef] : [])],
      ttlMs,
    });
    let git: LeaseGitForgeWorkspace | LeaseGitMirror;
    if (request.mode === "forge") {
      const url = repo.remoteUrl?.trim() ?? "";
      const access = url ? await this.ctx.sealForgeAccess(url, runtime.publicKey) : null;
      if (!access) {
        this.ctx.leases.end(lease.id);
        return { ok: false, state: "credential_unavailable", detail: credentialUnavailableDetail(runtime.name, url || "this repository") };
      }
      // No refresh URL: the credential cannot be renewed outside this lease.
      git = {
        mode: "forge",
        repoId: repo.id,
        branch: request.branch,
        baseBranch: request.baseBranch,
        expectedHead: request.recordedHead,
        forge: { url, access },
      };
    } else {
      // Fetched from the control plane with a read-only token: no forge credential leaves it.
      git = {
        url: `/api/git/${repo.id}.git`,
        repoId: repo.id,
        branch: request.branch,
        headSha: request.recordedHead,
        baseRef: request.mirrorBaseRef,
        pushRef: verifyPushRef(lease.id),
        token: lease.token,
      };
    }
    return {
      ok: true,
      runtimeId: runtime.runtimeId,
      runtimeName: runtime.name,
      checkout: { leaseId: lease.id, ttlMs, baseBranch: request.baseBranch, expectedHead: request.recordedHead, git },
      release: () => this.ctx.leases.end(lease.id),
    };
  }
}

/* ------------------------------------------------------------------ */
/* The registry and the setting                                        */
/* ------------------------------------------------------------------ */

/** The setting that names the provisioner. */
export const CHECKOUT_PROVISIONER_SETTING = "AUTOPILOT_CHECKOUT_PROVISIONER";

type ProvisionerFactory = (ctx: ProvisionerContext) => CheckoutProvisioner;

const provisioners = new Map<string, ProvisionerFactory>([["local", (ctx) => new LocalCheckoutProvisioner(ctx)]]);

/** Make a kind of runtime available to the setting. Returns a function that removes it again. */
export function registerCheckoutProvisioner(kind: string, factory: ProvisionerFactory): () => void {
  provisioners.set(kind, factory);
  return () => {
    if (provisioners.get(kind) === factory) provisioners.delete(kind);
  };
}

/** The provisioner the setting names, or why there is none. */
export function checkoutProvisioner(
  ctx: ProvisionerContext,
  kind = process.env[CHECKOUT_PROVISIONER_SETTING]?.trim() || "local",
): CheckoutProvisioner | { error: string } {
  const factory = provisioners.get(kind);
  return factory
    ? factory(ctx)
    : { error: `${CHECKOUT_PROVISIONER_SETTING} names "${kind}", which no installed runtime kind provides (${[...provisioners.keys()].join(", ")}).` };
}

/* ------------------------------------------------------------------ */
/* Reading the request                                                 */
/* ------------------------------------------------------------------ */

type Row = Record<string, any>;

/** What a Verify step needs to know about a workstream's checkout; null for an unknown workstream. */
export async function loadCheckoutRequest(db: Db, repos: RepoManager, workstreamId: string): Promise<CheckoutRequest | null> {
  const ws = await db.one<Row>(
    `select w.id, w.branch, w.base_branch, w.workspace_mode, w.repo_ready, w.head_sha, w.repo_id,
            w.unpushed_runtime_id, w.unpushed_sha, r.remote_url,
            (select runtime_id from runs where workstream_id = w.id and runtime_id is not null
              order by created_at desc limit 1) as last_runtime_id
       from workstreams w left join repos r on r.id = w.repo_id where w.id = $1`,
    [workstreamId],
  );
  if (!ws) return null;
  const mode = ws.repo_id ? fixedWorkspaceMode(ws) : null;
  const branch = String(ws.branch ?? "");
  const baseBranch = String(ws.base_branch ?? "main");
  const repoId = ws.repo_id ? String(ws.repo_id) : null;
  let recordedHead: string | null = null;
  let mirrorBaseRef: string | null = null;
  if (mode === "forge") recordedHead = ws.head_sha ? String(ws.head_sha) : null;
  if (mode === "mirror" && repoId) {
    const mirror = repos.mirrorPath(repoId);
    recordedHead = await repos.revParse(mirror, `refs/heads/${branch}`).catch(() => null);
    for (const ref of [baseRefFor(ws.remote_url, baseBranch), `refs/heads/${baseBranch}`]) {
      if (await repos.hasRef(mirror, ref).catch(() => false)) {
        mirrorBaseRef = ref;
        break;
      }
    }
  }
  const unpushed: UnpushedWork | null =
    ws.unpushed_runtime_id && ws.unpushed_sha ? { runtimeId: String(ws.unpushed_runtime_id), sha: String(ws.unpushed_sha) } : null;
  const ids = [ws.last_runtime_id, unpushed?.runtimeId].filter((id): id is string => typeof id === "string" && id.length > 0);
  const names: Record<string, string> = {};
  for (const row of ids.length ? await db.rows<Row>(`select id, name from runtimes where id = any($1)`, [ids]) : []) {
    names[String(row.id)] = String(row.name ?? row.id);
  }
  return {
    workstreamId,
    branch,
    baseBranch,
    mode,
    repo: repoId ? { id: repoId, remoteUrl: ws.remote_url ? String(ws.remote_url) : null } : null,
    recordedHead,
    mirrorBaseRef,
    lastRuntimeId: ws.last_runtime_id ? String(ws.last_runtime_id) : null,
    unpushed,
    names,
    sharedPath: repos.homePath(workstreamId),
  };
}

/* ------------------------------------------------------------------ */
/* What is running now                                                 */
/* ------------------------------------------------------------------ */

/** A Verify step in progress, as the panel polls it. */
export interface VerifyActivityView {
  state: "idle" | "preparing" | "running";
  action?: string;
  runtimeName?: string;
  /** The latest progress line. */
  detail?: string;
  since?: string;
}

/** One Verify step at a time per workstream, and what it is doing. */
export class VerifyActivity {
  private current = new Map<string, VerifyActivityView>();

  /** False when a step already runs for this workstream. */
  begin(workstreamId: string, action: string): boolean {
    if (this.current.has(workstreamId)) return false;
    this.current.set(workstreamId, { state: "running", action, since: new Date().toISOString() });
    return true;
  }

  update(workstreamId: string, patch: Partial<VerifyActivityView>) {
    const now = this.current.get(workstreamId);
    if (now) this.current.set(workstreamId, { ...now, ...patch });
  }

  end(workstreamId: string) {
    this.current.delete(workstreamId);
  }

  view(workstreamId: string): VerifyActivityView {
    return this.current.get(workstreamId) ?? { state: "idle" };
  }
}
