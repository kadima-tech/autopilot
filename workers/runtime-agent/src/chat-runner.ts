import { mkdir, lstat, readFile } from "node:fs/promises";
import path from "node:path";
import {
  capEventPayload,
  chatForLease,
  leaseMessageHeader,
  type ControlToWorker,
  type LeaseMessageKind,
  type ReportedRunUsage,
} from "@autopilot/contracts";
import { mergeReportedUsage, reportableUsage } from "./usage-events";
import { composeRunPrompt } from "./adapters/prompt";
import type { Adapter, AdapterContext } from "./adapters/types";
import {
  materialiseDesign,
  prepareGitWorktree,
  pushGitWorktree,
  rebaseToolGrants,
  rebaseTools,
  scratchPath,
  type GitTransportConfig,
} from "./git-workspace";
import { writePlanningContext } from "./planning-context";

export type Lease = Extract<ControlToWorker, { type: "lease" }>;

export interface ChatRunnerDeps {
  adapters: Record<string, Adapter>;
  send(msg: Record<string, unknown>): void;
  /** The worker protocol the connected control plane speaks; read on every send. */
  protocol(): number;
  log(msg: string): void;
  heartbeatMs: number;
  /** Where `git` transport leases keep their clones and scratch directories. Without it they fail. */
  git?: GitTransportConfig;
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
 * git-worktree turn is fetched from the control plane first and pushed back
 * before `complete`, which then carries the pushed `headSha`.
 */
export async function runChatLease(lease: Lease, controller: AbortController, deps: ChatRunnerDeps): Promise<void> {
  const { runId, workstreamId, leaseId, epoch, adapter, model, workspace, profile, resumeSessionId } = lease;
  const chat = chatForLease(lease);
  const header = (kind: LeaseMessageKind) => leaseMessageHeader(kind, chat.surface, deps.protocol());
  const transport = workspace?.transport ?? "shared";
  const startedAt = Date.now();
  let reported: ReportedRunUsage = {};
  const reportUsage = (usage: ReportedRunUsage) => {
    reported = mergeReportedUsage(reported, usage);
  };
  const usage = () => reportableUsage(reported, Date.now() - startedAt);

  const heartbeat = setInterval(() => {
    deps.send({ ...header("heartbeat"), runId, leaseId, epoch });
  }, deps.heartbeatMs);

  const emit = (type: string, payload: Record<string, unknown>) => {
    deps.send({ ...header("event"), runId, leaseId, epoch, event: { type, payload: capEventPayload(type, payload) } });
  };

  let gitWorktree: string | null = null;
  const pushed = async (keepPartial?: string): Promise<{ headSha?: string }> => {
    if (!gitWorktree || !lease.git) return {};
    return { headSha: await pushGitWorktree(gitWorktree, lease.git, { keepPartial }) };
  };

  try {
    const adapterFn = deps.adapters[adapter];
    if (!adapterFn) throw new Error(`unsupported adapter: ${adapter}`);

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
        emit("run.progress", { message: "Fetching the workstream from the control plane", step: 1, total: 3 });
        gitWorktree = worktree = await prepareGitWorktree(config, workstreamId, lease.git, workspace.baseBranch);
        task = { ...task, design: await materialiseDesign(worktree, task.design) };
      }
      tools = rebaseTools(config.controlBase, tools);
      toolGrants = rebaseToolGrants(config.controlBase, toolGrants);
    }
    if (!worktree) throw new Error("control plane did not provide a worktree");

    deps.log(`lease ${runId} adapter=${adapter} worktree=${worktree} transport=${transport}`);

    if (chat.workspace === "scratch") await mkdir(worktree, { recursive: true });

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
      branch: workspace.branch,
      baseBranch: workspace.baseBranch,
      workstreamBranch: workspace.baseRef,
      model,
      task: adapterTask,
      emit,
      reportUsage,
      signal: controller.signal,
      log: deps.log,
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
      summary,
      ...output,
      ...head,
      usage: usage(),
    });
    deps.log(`completed ${runId}`);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    const aborted = controller.signal.aborted;
    // Whatever the harness committed reaches the branch, as it does in a
    // shared worktree; the control plane decides whether to integrate it.
    const head = await pushed(aborted ? `Interrupted: ${lease.task.title}` : undefined).catch((pushError: unknown) => {
      deps.log(`could not push ${runId}: ${pushError instanceof Error ? pushError.message : String(pushError)}`);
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
    deps.log(`failed ${runId}: ${message}`);
  } finally {
    clearInterval(heartbeat);
  }
}
