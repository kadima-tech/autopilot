/*
 * Workstream presentation vectors: inputs with the TypeScript answers, so
 * `crates/contracts` presents a workstream exactly as the API does
 * (`src/workstream-presentation.ts`).
 */

import type { ChangeRequestStatus } from "../src/index";
import { autoArchiveReason, workstreamPresentation, type AutoArchiveInput, type CiObservation, type PresentationInput } from "../src/workstream-presentation";

const change = (mergeable: boolean | null, mergeableState: string, extra: Partial<ChangeRequestStatus> = {}): ChangeRequestStatus => ({
  provider: "github",
  number: 4,
  url: "https://github.com/o/r/pull/4",
  state: "open",
  merged: false,
  mergeable,
  mergeableState,
  headBranch: "agent/x",
  headSha: null,
  baseSha: null,
  mergeCommitSha: null,
  ...extra,
});

const ci = (status: string | null, state = "ok"): CiObservation => ({ state, status, conclusion: null, verifiedAt: "2026-11-23T10:00:00Z" });

export function renderPresentationVectors(): string {
  const base: PresentationInput = {
    status: "ready_for_review",
    archived: false,
    branch: "agent/x",
    prNumber: 4,
    prUrl: "https://github.com/o/r/pull/4",
    changeRequest: null,
    ci: null,
    attentionCount: 0,
    latestRunStatus: "completed",
  };
  const c = (name: string, input: Partial<PresentationInput>) => {
    const full = { ...base, ...input };
    return { name, input: full, expected: workstreamPresentation(full) };
  };
  const cases = [
    c("archived wins over everything", { archived: true, status: "running", latestRunStatus: "failed" }),
    c("merged work", { status: "done" }),
    c("cancelled work", { status: "cancelled" }),
    c("a failed workstream", { status: "failed", latestRunStatus: "failed" }),
    c("needs the user", { status: "needs_action", attentionCount: 1 }),
    c("running", { status: "running", latestRunStatus: "running" }),
    c("retired in_progress is running", { status: "in_progress" }),
    c("backlog has no branch", { status: "backlog" }),
    c("no branch yet", { branch: "  ", status: "ready_for_review" }),
    c("queued", { status: "queued", latestRunStatus: "queued" }),
    c("conflicts come before CI", { changeRequest: change(false, "dirty"), ci: ci("failed") }),
    c("CI failing before ready", { changeRequest: change(true, "clean"), ci: ci("failed") }),
    c("CI running", { changeRequest: change(true, "clean"), ci: ci("running") }),
    c("CI pending is running", { changeRequest: change(true, "clean"), ci: ci("pending") }),
    c("ready to merge", { changeRequest: change(true, "clean"), ci: ci("passed") }),
    c("unread CI says nothing", { changeRequest: change(true, "clean"), ci: ci(null, "connection_required") }),
    c("a draft", { changeRequest: change(true, "clean", { draft: true }) }),
    c("CI failing beats draft", { changeRequest: change(true, "draft"), ci: ci("failed") }),
    c("blocked by the forge", { changeRequest: change(false, "blocked") }),
    c("merged on the forge", { changeRequest: change(null, "merged", { merged: true, state: "merged" }) }),
    c("in review without an answer", {}),
    c("a local merge with no change request is ready", { status: "ready_to_merge", prNumber: null, prUrl: null }),
    c("a linked change with an unknown answer stays in review", { status: "ready_to_merge" }),
    c("an attention item needs action", { attentionCount: 2 }),
    c("a stalled run shows the stopped banner", { status: "needs_action", latestRunStatus: "stalled" }),
    c("an archived stopped run shows no banner", { archived: true, latestRunStatus: "failed" }),
    c("done is not active", { status: "done" }),
    c("a finished investigation reported its findings", { status: "done", branch: "", prNumber: null, prUrl: null, investigation: true }),
    c("a queued investigation has no branch to wait for", { status: "queued", branch: "", prNumber: null, prUrl: null, investigation: true, latestRunStatus: "queued" }),
    c("a running investigation is working", { status: "running", branch: "", prNumber: null, prUrl: null, investigation: true, latestRunStatus: "running" }),
  ];
  const archiveBase: AutoArchiveInput = {
    status: "done",
    archived: false,
    archiveDecided: false,
    liveRun: false,
    unpushed: false,
    openChange: false,
    changeClosed: false,
    changeMerged: false,
    attentionCount: 0,
  };
  const a = (name: string, input: Partial<AutoArchiveInput>) => {
    const full = { ...archiveBase, ...input };
    return { name, input: full, expected: autoArchiveReason(full) };
  };
  const archive = [
    a("merged work is archived", { status: "done" }),
    a("a merged workstream with a stale open reading is still archived", { status: "done", openChange: true }),
    a("cancelled work with nothing open is archived", { status: "cancelled" }),
    a("a failed workstream with nothing open is archived", { status: "failed" }),
    a("a closed change request is archived", { status: "ready_for_review", changeClosed: true }),
    a("a failed workstream whose change is closed is archived for the change", { status: "failed", changeClosed: true }),
    a("an already archived workstream is left alone", { archived: true }),
    a("a restored workstream stays restored", { archiveDecided: true }),
    a("a live run is never archived", { liveRun: true }),
    a("unpushed commits are never archived", { unpushed: true }),
    a("an open change request is never archived", { status: "cancelled", openChange: true }),
    a("unresolved attention is never archived", { status: "failed", attentionCount: 1 }),
    a("review work stays in the live list", { status: "ready_to_merge" }),
    a("a merged change request is archived before the mirror catches up", { status: "ready_to_merge", changeMerged: true }),
    a("a merged change request is archived despite open attention", { status: "needs_action", changeMerged: true, attentionCount: 1 }),
    a("a merged change request with a live run waits for it", { status: "running", changeMerged: true, liveRun: true }),
    a("a merged change request with unpushed commits is kept", { status: "ready_to_merge", changeMerged: true, unpushed: true }),
    a("a merged change request restored after the merge stays restored", { status: "ready_to_merge", changeMerged: true, archiveDecided: true }),
    a("running work stays in the live list", { status: "running", liveRun: true }),
    a("queued work stays in the live list", { status: "queued" }),
  ];
  return `${JSON.stringify({ cases, archive }, null, 2)}\n`;
}
