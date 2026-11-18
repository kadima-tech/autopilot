import { mkdir, lstat, readFile } from "node:fs/promises";
import path from "node:path";
import {
  capEventPayload,
  chatForLease,
  leaseMessageHeader,
  openForgeGitAccess,
  type ControlToWorker,
  type ForgeGitAccess,
  type LeaseGit,
  type LeaseMessageKind,
  type ReportedRunUsage,
} from "@autopilot/contracts";
import { mergeReportedUsage, reportableUsage } from "./usage-events";
import { composeRunPrompt } from "./adapters/prompt";
import type { Adapter, AdapterContext } from "./adapters/types";
import {
  credentialRejectedMessage,
  decryptLeaseCredential,
  looksLikeCredentialRejection,
  Redactor,
  type RunCredential,
} from "./run-credential";
import {
  materialiseDesign,
  prepareGitWorktree,
  pushGitWorktree,
  rebaseToolGrants,
  rebaseTools,
  scratchPath,
  type GitPushReport,
  type GitTransportConfig,
  type PreparedGitWorktree,
} from "./git-workspace";
import { writePlanningContext } from "./planning-context";
import { prepareAttachments } from "./attachments";

export type Lease = Extract<ControlToWorker, { type: "lease" }>;

/** The abort reason of a `cancel` that said `keepWork`: the turn was interrupted to steer it. */
export const KEEP_WORK = "keep-work";

export interface ChatRunnerDeps {
  adapters: Record<string, Adapter>;
  send(msg: Record<string, unknown>): void;
  /** The worker protocol the connected control plane speaks; read on every send. */
  protocol(): number;
  log(msg: string): void;
  heartbeatMs: number;
  /** Where `git` transport leases keep their clones and scratch directories. Without it they fail. */
  git?: GitTransportConfig;
  /**
   * The vault key this connection unwrapped from `hello.ok`, or null when the
   * control plane did not wrap one for this runtime. Read on every lease so a
   * reconnect can replace it.
   */
  vaultKey?: () => string | null;
  /** Why the last unwrap failed, for an actionable lease error. */
  vaultError?: () => string | null;
  /** HTTP base of the control plane, used by broker minting and tool URLs. */
  controlBase?: string;
  /** This runtime's X25519 secret key, which opens the forge credential a git lease seals to it. */
  runtimeSecretKey?: () => string | null;
}

/**
 * Open the forge credential sealed to this runtime. Null when the lease has
 * none or it cannot be opened: the forge is then tried without one (a public
 * repository). A mirror lease falls back to the control plane; a forge lease
 * fails with the forge's own refusal.
 */
async function openForgeAccess(
  git: LeaseGit,
  secretKey: string | null,
  log: (msg: string) => void,
): Promise<ForgeGitAccess | null> {
  if (!git.forge?.access) return null;
  if (!secretKey) {
    log("the lease carries a forge credential but this runtime has no identity key to open it");
    return null;
  }
  try {
    return await openForgeGitAccess(git.forge.access, secretKey);
  } catch {
    log("could not open the forge credential sealed to this runtime; its key may have changed");
    return null;
  }
}

/**
 * Run one leased chat turn, whatever surface it belongs to.
 *
 * Everything that differs between surfaces comes from the lease's `chat`
 * (derived from `purpose` when an older control plane sent none): the
 * workspace, the context file, the prompt parts, the tool grants and the output
 * file. Nothing here branches on the surface itself.
 *
 * The workspace transport decides where the turn runs. `shared` uses the
 * control plane's path. `git` uses this worker's own data directory: a
 * git-worktree turn is fetched first and pushed back before `complete` (to
 * the control plane or to the forge, as `lease.git.mode` says), which then
 * carries the pushed `headSha`.
 */
export async function runChatLease(lease: Lease, controller: AbortController, deps: ChatRunnerDeps): Promise<void> {
  const { runId, workstreamId, leaseId, epoch, adapter, model, workspace, profile, resumeSessionId, billing, broker } = lease;
  const chat = chatForLease(lease);
  const header = (kind: LeaseMessageKind) => leaseMessageHeader(kind, chat.surface, deps.protocol());
  const transport = workspace?.transport ?? "shared";
  const startedAt = Date.now();
  // One run, one redaction scope. The credential is added here before the
  // adapter starts, so every log, event, summary and failure below is filtered.
  const redactor = new Redactor();
  const log = (msg: string) => deps.log(redactor.text(msg));
  // The mint capability can spend the account's lineage, so it is redacted like
  // a credential even though it is not the refresh token itself.
  if (broker?.token) redactor.add(broker.token);
  let credential: RunCredential | null = null;
  let reported: ReportedRunUsage = {};
  const reportUsage = (usage: ReportedRunUsage) => {
    reported = mergeReportedUsage(reported, usage);
  };
  const usage = () => reportableUsage(reported, Date.now() - startedAt);

  const heartbeat = setInterval(() => {
    deps.send({ ...header("heartbeat"), runId, leaseId, epoch });
  }, deps.heartbeatMs);

  const emit = (type: string, payload: Record<string, unknown>) => {
    deps.send({
      ...header("event"),
      runId,
      leaseId,
      epoch,
      event: { type, payload: redactor.value(capEventPayload(type, payload)) },
    });
  };

  let gitWorktree: PreparedGitWorktree | null = null;
  let forgeAccess: ForgeGitAccess | null = null;
  const pushed = async (keepPartial?: string): Promise<GitPushReport> => {
    if (!gitWorktree || !lease.git) return {};
    return pushGitWorktree(gitWorktree, lease.git, { keepPartial, forgeAccess, conflictFix: lease.conflictFix === true });
  };

  try {
    const adapterFn = deps.adapters[adapter];
    if (!adapterFn) throw new Error(`unsupported adapter: ${adapter}`);

    // Decrypt before touching the workspace: a credential that cannot be
    // opened must fail the run with a clear reason, not fall back to a login or
    // be retried on another machine.
    if (lease.credential) {
      const vaultKey = deps.vaultKey?.() ?? null;
      if (!vaultKey) {
        throw new Error(
          deps.vaultError?.() ??
            "credential unavailable: this runtime has no wrapped vault key. Approve it and rewrap the vault.",
        );
      }
      credential = await decryptLeaseCredential(vaultKey, lease.credential);
      redactor.add(credential.value);
    }

    let worktree = workspace?.path ?? "";
    let task = lease.task;
    let tools = lease.tools;
    let toolGrants = chat.toolGrants;
    if (transport === "git") {
      const config = deps.git;
      if (!config) throw new Error("this runtime has no data directory for git workspaces");
      if (chat.workspace === "scratch") {
        worktree = scratchPath(config, chat.surface, workstreamId, runId);
      } else {
        if (!lease.git) throw new Error("control plane did not provide a git workspace");
        forgeAccess = await openForgeAccess(lease.git, deps.runtimeSecretKey?.() ?? null, log);
        for (const value of Object.values(forgeAccess?.env ?? {})) redactor.add(value);
        const fetching = (message: string) => emit("run.progress", { message, step: 1, total: 3 });
        fetching(lease.git.forge ? "Fetching the repository from its forge" : "Fetching the workstream from the control plane");
        gitWorktree = await prepareGitWorktree(config, workstreamId, lease.git, workspace.baseBranch, {
          forgeAccess,
          onProgress: fetching,
          onForgeFallback: (reason) => log(`could not fetch ${lease.git?.forge?.url} directly (${reason}); fetching the base from the control plane`),
        });
        worktree = gitWorktree.path;
        task = { ...task, design: await materialiseDesign(worktree, task.design) };
      }
      tools = rebaseTools(config.controlBase, tools);
      toolGrants = rebaseToolGrants(config.controlBase, toolGrants);
    }
    if (!worktree) throw new Error("control plane did not provide a worktree");

    log(`lease ${runId} adapter=${adapter} worktree=${worktree} transport=${transport}`);

    if (chat.workspace === "scratch") await mkdir(worktree, { recursive: true });

    // Images travel with the lease and are written into the turn's workspace.
    // The prompt names their absolute paths so a vision-capable harness can
    // read them; the transcript already carries the reference by id.
    if (task.attachments?.length) {
      const prepared = await prepareAttachments(worktree, task.attachments);
      const paths = new Map(prepared.files.map((file) => [file.id, file.path] as const));
      task = {
        ...task,
        objective: [task.objective, prepared.objective].filter(Boolean).join("\n\n"),
        attachments: task.attachments.map((attachment) => ({
          ...attachment,
          path: paths.get(attachment.id),
        })),
      };
      emit("run.progress", {
        message: `Prepared ${prepared.files.length} attached image${prepared.files.length === 1 ? "" : "s"}`,
      });
      log(`materialised ${prepared.files.length} attachment(s) for ${runId}`);
    }

    let adapterTask = task;
    if (chat.contextFile) {
      const contextPath = path.join(worktree, chat.contextFile.file);
      await writePlanningContext(contextPath, task.objective);
      adapterTask = { ...task, objective: chat.contextFile.objective.replaceAll("{path}", contextPath) };
    }

    const prompt = composeRunPrompt(
      { ...chat, toolGrants },
      {
        task: adapterTask,
        worktree,
        branch: workspace.branch,
        baseBranch: workspace.baseBranch,
        workstreamBranch: workspace.baseRef,
      },
    );

    const result = await adapterFn({
      runId,
      workstreamId,
      workspaceKind: chat.workspace,
      prompt,
      worktree,
      tools: tools ?? null,
      toolGrants,
      resumeSessionId: resumeSessionId ?? null,
      profile: (profile ?? null) as AdapterContext["profile"],
      credential,
      billing: billing ?? null,
      broker: broker ?? null,
      controlBase: deps.controlBase ?? null,
      branch: workspace.branch,
      baseBranch: workspace.baseBranch,
      workstreamBranch: workspace.baseRef,
      model,
      task: adapterTask,
      emit,
      reportUsage,
      signal: controller.signal,
      log,
    });

    let output: Record<string, unknown> = {};
    let summary = result.summary;
    if (chat.output) {
      const outputPath = path.join(worktree, chat.output.file);
      const info = await lstat(outputPath).catch((err: NodeJS.ErrnoException) => {
        if (err.code === "ENOENT") return null;
        throw err;
      });
      if (!info) {
        // No output file: the harness stopped to say something instead, and the
        // control plane decides what that reply means. Its own words only, never
        // the adapter's fallback summary.
        summary = result.reply ?? "";
      } else {
        if (!info.isFile() || info.size > chat.output.maxBytes) {
          throw new Error(`The ${chat.surface} artifact must be a JSON file under ${Math.round(chat.output.maxBytes / (1024 * 1024))} MB.`);
        }
        const parsed: unknown = JSON.parse(await readFile(outputPath, "utf8"));
        output = deps.protocol() >= 2 ? { output: parsed } : { artifact: parsed };
      }
    }
    const head = await pushed();
    deps.send({
      ...header("complete"),
      runId,
      leaseId,
      epoch,
      status: "completed",
      summary: redactor.text(summary),
      ...redactor.value(output),
      ...head,
      usage: usage(),
    });
    log(`completed ${runId}`);
  } catch (err) {
    let message = err instanceof Error ? err.message : String(err);
    // A harness that rejects the token gets the one actionable failure. It is
    // never retried on another runtime, because the run is already failed here.
    if (credential && looksLikeCredentialRejection(message)) {
      message = credentialRejectedMessage(adapter, credential.envVar);
    }
    message = redactor.text(message);
    const aborted = controller.signal.aborted;
    // Whatever the harness committed reaches the branch, as it does in a
    // shared worktree; the control plane decides whether to integrate it. A
    // forge push lands on the branch itself, so a cancelled turn's work is
    // pushed only when the control plane asked to keep it.
    const dropped = aborted && lease.git?.mode === "forge" && controller.signal.reason !== KEEP_WORK;
    const head = dropped
      ? {}
      : await pushed(aborted ? `Interrupted: ${lease.task.title}` : undefined).catch((pushError: unknown): GitPushReport => {
          log(`could not push ${runId}: ${pushError instanceof Error ? pushError.message : String(pushError)}`);
          return {};
        });
    deps.send({
      ...header("complete"),
      runId,
      leaseId,
      epoch,
      status: aborted ? "cancelled" : "failed",
      error: message,
      ...head,
      usage: usage(),
    });
    log(`failed ${runId}: ${message}`);
  } finally {
    clearInterval(heartbeat);
  }
}
