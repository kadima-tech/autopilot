import { clip, workstreamTranscript } from "../../apps/plugin-host/src/domain/workstream-transcript";
import { readChangeDiff } from "../../apps/plugin-host/src/domain/change-diff";
import type { Db } from "../../apps/plugin-host/src/db";
import type { ProjectWorkflowNode } from "@autopilot/contracts";
import { POST_MERGE_AGENT } from "./ids";
import { POST_MERGE_INSTRUCTIONS } from "./prompts";
import { queueDebtTurn, type DebtTurnDeps } from "./turns";

const DIFF_CHARS = 16_000;

const text = (value: unknown): string | undefined => (typeof value === "string" && value.trim() ? value.trim() : undefined);

/**
 * `pr.merged` reached a project's post-merge debt node. Reads the merged
 * workstream's transcript and the code it changed, and queues the agent that
 * looks for shortcuts and debt in them. Nothing here throws: a debt node that
 * cannot start says so in its log and the merge carries on.
 */
export async function onMerged(
  deps: DebtTurnDeps & { db: Db },
  input: { projectId: string; payload: Record<string, unknown>; node: Pick<ProjectWorkflowNode, "harness"> | null; log: (message: string) => void },
): Promise<{ queued: boolean; reason?: string }> {
  const { payload } = input;
  const workstreamId = text(payload.workstreamId);
  try {
    const title = text(payload.title) ?? "the merged change";
    const remoteUrl = text(payload.remoteUrl);
    const number = typeof payload.number === "number" && Number.isInteger(payload.number) ? payload.number : null;
    const transcript = workstreamId ? await workstreamTranscript(deps.db, workstreamId) : "";
    let diff = "";
    let diffError: string | null = null;
    if (remoteUrl) {
      try {
        diff = clip((await readChangeDiff({ remoteUrl, number, base: text(payload.base), head: text(payload.head) })).patch, DIFF_CHARS);
      } catch (error) {
        diffError = error instanceof Error ? error.message : String(error);
      }
    }
    const taskId = text(payload.taskId);
    await queueDebtTurn(
      deps,
      {
        agent: POST_MERGE_AGENT,
        projectId: input.projectId,
        workstreamId: workstreamId ?? null,
        projectTaskId: taskId ?? null,
        title: `Technical debt after ${title}`.slice(0, 200),
        objective: [`Merged change: ${title}`, number != null ? `Pull request #${number}` : "", text(payload.url) ?? "", "Find the technical debt this change created or revealed, and the shortcuts taken to deliver it."]
          .filter(Boolean)
          .join("\n"),
        instructions: [
          ...POST_MERGE_INSTRUCTIONS,
          `Transcript of the agent that wrote the change:\n${transcript || "(no transcript was recorded)"}`,
          diff
            ? `Code changes (diff of the merged pull request):\n${diff}`
            : `The code changes could not be read${diffError ? ` (${diffError})` : ""}. Say so in couldNotInspect and judge from the transcript alone.`,
        ],
      },
      input.node,
      { kind: "merge", ...(workstreamId ? { workstreamId } : {}), ...(taskId ? { taskId } : {}), title, ...(number != null ? { number } : {}), ...(text(payload.url) ? { url: text(payload.url) } : {}) },
    );
    return { queued: true };
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    input.log(`technical debt after merge was not started: ${reason}`);
    return { queued: false, reason };
  }
}
