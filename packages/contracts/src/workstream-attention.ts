/**
 * What a workstream's derived attention says about commits one computer holds
 * unpushed. The projector writes these into `attention_items`, in TypeScript
 * and in Rust (`crates/contracts/src/workstream_attention.rs`), so the
 * wording exists here once; `fixtures/workstream-attention.json` holds the
 * Rust port to the same answers.
 */

import type { PushRefusalKind } from "./index";

/** What has to change before a refused push can succeed. */
export function pushRefusalFix(kind: PushRefusalKind): string {
  switch (kind) {
    case "workflow_scope":
      return "The forge credential may not change GitHub Actions workflows (`.github/workflows/`). Reconnect GitHub with the `workflow` scope, or give the token that permission, then try the push again.";
    case "credential":
      return "The forge refused the credential. Reconnect the forge with an account that can push to the repository, then try the push again.";
    case "rule":
      return "A protected branch, hook or repository rule on the forge refused the branch. Change the rule, then try the push again.";
    default:
      return "Try the push again.";
  }
}

/** The attention for commits the forge refused. */
export function unpushedRefusedAttention(computer: string, sha: string, kind: PushRefusalKind): { title: string; detail: string } {
  return {
    title: `The forge refused the push from ${computer}`,
    detail: `${computer} holds commits of this workstream that the forge refused (${sha.slice(0, 7)}). ${pushRefusalFix(kind)} Or discard them: the next run then starts from what the forge has, without that work.`,
  };
}

/** What the user is told about commits one computer holds unpushed, with the way out when it will not come back. */
export function unpushedAttentionDetail(computer: string, sha: string): string {
  return `${computer} holds commits of this workstream that never reached the forge (${sha.slice(0, 7)}). The next run waits for that computer and pushes them. If it will not come back, discard them: the next run then starts on another computer from what the forge has, without that work.`;
}
