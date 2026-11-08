import type { AttentionItem, WorkstreamView } from "@autopilot/contracts";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

/**
 * The in-app half of desktop attention. Native notifications cover the case
 * where another app is in front; this chip is the persistent affordance when
 * the workbench is already visible, especially after the sidebar is collapsed.
 */
export function AttentionChip({ state }: { state: UiState }) {
  const rows: Array<{ workstream: WorkstreamView; item: AttentionItem }> = [];
  for (const workstream of state.workstreams) {
    for (const item of workstream.attentions) rows.push({ workstream, item });
  }
  if (rows.length === 0) return null;

  const urgent = rows.some(({ item }) => item.severity === "urgent");
  const label =
    rows.length === 1 ? "1 needs attention" : `${rows.length} need attention`;
  const preview = rows
    .slice(0, 3)
    .map(({ workstream, item }) => `${item.title} — ${workstream.title}`)
    .join("\n");

  return (
    <button
      className={`btn attention ${urgent ? "urgent" : ""}`}
      title={`${label}\n${preview}`}
      onClick={() => store.focusAttention()}
      aria-label={`${label}. Open the most urgent item.`}
    >
      <I.IconBell size={13} />
      {label}
    </button>
  );
}
