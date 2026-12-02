/*
 * Workstream attention vectors: the wording the projector writes for a
 * discovery waiting on the user and for unpushed commits, with the TypeScript
 * answers, so `crates/contracts` is held to the same text
 * (`src/discovery.ts`, `src/workstream-attention.ts`).
 */

import { DISCOVERY_STATUSES, discoveryAttention } from "../src/discovery";
import { PushRefusalKind } from "../src/index";
import { pushRefusalFix, unpushedAttentionDetail, unpushedRefusedAttention } from "../src/workstream-attention";

const HOLDERS: Array<[string, string]> = [
  ["build-box", "0123456789abcdef"],
  ["another computer", "abc"],
  ["Ünïcode laptop 🚀", "🚀🚀🚀abcdef"],
  ["", ""],
];

export function renderWorkstreamAttentionVectors(): string {
  const discovery = DISCOVERY_STATUSES.map((status) => ({ status, attention: discoveryAttention(status) }));
  const fixes = PushRefusalKind.options.map((kind) => ({ kind, fix: pushRefusalFix(kind) }));
  const unpushed = HOLDERS.map(([computer, sha]) => ({ computer, sha, detail: unpushedAttentionDetail(computer, sha) }));
  const refused = HOLDERS.flatMap(([computer, sha]) =>
    PushRefusalKind.options.map((kind) => ({ computer, sha, kind, attention: unpushedRefusedAttention(computer, sha, kind) })),
  );
  return `${JSON.stringify({ discovery, fixes, unpushed, refused }, null, 2)}\n`;
}
