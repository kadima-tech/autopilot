import { mkdir, lstat, readFile } from "node:fs/promises";
import path from "node:path";
import { capEventPayload, chatForLease, leaseMessageHeader, type ControlToWorker, type LeaseMessageKind } from "@autopilot/contracts";
import { composeRunPrompt } from "./adapters/prompt";
import type { Adapter, AdapterContext } from "./adapters/types";
import { writePlanningContext } from "./planning-context";

export type Lease = Extract<ControlToWorker, { type: "lease" }>;

export interface ChatRunnerDeps {
  adapters: Record<string, Adapter>;
  send(msg: Record<string, unknown>): void;
  /** The worker protocol the connected control plane speaks; read on every send. */
  protocol(): number;
  log(msg: string): void;
  heartbeatMs: number;
}

/**
 * Run one leased chat turn, whatever surface it belongs to.
 *
 * Everything that differs between surfaces comes from the lease's `chat`
 * (derived from `purpose` when an older control plane sent none): the
 * workspace, the context file, the prompt parts, the tool grants and the output
 * file. Nothing here branches on the surface itself.
 */
export async function runChatLease(lease: Lease, controller: AbortController, deps: ChatRunnerDeps): Promise<void> {
  const { runId, workstreamId, leaseId, epoch, adapter, model, task, workspace, profile, tools, resumeSessionId } = lease;
  const chat = chatForLease(lease);
  const header = (kind: LeaseMessageKind) => leaseMessageHeader(kind, chat.surface, deps.protocol());

  const heartbeat = setInterval(() => {
    deps.send({ ...header("heartbeat"), runId, leaseId, epoch });
  }, deps.heartbeatMs);

  const emit = (type: string, payload: Record<string, unknown>) => {
    deps.send({ ...header("event"), runId, leaseId, epoch, event: { type, payload: capEventPayload(type, payload) } });
  };

  deps.log(`lease ${runId} adapter=${adapter} worktree=${workspace?.path || "(none)"}`);

  try {
    const adapterFn = deps.adapters[adapter];
    if (!adapterFn) throw new Error(`unsupported adapter: ${adapter}`);
    if (!workspace?.path) throw new Error("control plane did not provide a worktree");

    if (chat.workspace === "scratch") await mkdir(workspace.path, { recursive: true });

    let adapterTask = task;
    if (chat.contextFile) {
      const contextPath = path.join(workspace.path, chat.contextFile.file);
      await writePlanningContext(contextPath, task.objective);
      adapterTask = { ...task, objective: chat.contextFile.objective.replaceAll("{path}", contextPath) };
    }

    const prompt = composeRunPrompt(chat, {
      task: adapterTask,
      worktree: workspace.path,
      branch: workspace.branch,
      baseBranch: workspace.baseBranch,
      workstreamBranch: workspace.baseRef,
    });

    const result = await adapterFn({
      runId,
      workstreamId,
      workspaceKind: chat.workspace,
      prompt,
      worktree: workspace.path,
      tools: tools ?? null,
      toolGrants: chat.toolGrants,
      resumeSessionId: resumeSessionId ?? null,
      profile: (profile ?? null) as AdapterContext["profile"],
      branch: workspace.branch,
      baseBranch: workspace.baseBranch,
      workstreamBranch: workspace.baseRef,
      model,
      task: adapterTask,
      emit,
      signal: controller.signal,
      log: deps.log,
    });

    let output: Record<string, unknown> = {};
    if (chat.output) {
      const outputPath = path.join(workspace.path, chat.output.file);
      const info = await lstat(outputPath);
      if (!info.isFile() || info.size > chat.output.maxBytes) {
        throw new Error(`The ${chat.surface} artifact must be a JSON file under ${Math.round(chat.output.maxBytes / (1024 * 1024))} MB.`);
      }
      const parsed: unknown = JSON.parse(await readFile(outputPath, "utf8"));
      output = deps.protocol() >= 2 ? { output: parsed } : { artifact: parsed };
    }
    deps.send({ ...header("complete"), runId, leaseId, epoch, status: "completed", summary: result.summary, ...output });
    deps.log(`completed ${runId}`);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    deps.send({
      ...header("complete"),
      runId,
      leaseId,
      epoch,
      status: controller.signal.aborted ? "cancelled" : "failed",
      error: message,
    });
    deps.log(`failed ${runId}: ${message}`);
  } finally {
    clearInterval(heartbeat);
  }
}
