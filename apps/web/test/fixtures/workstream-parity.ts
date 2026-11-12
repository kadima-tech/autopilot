import type { StoredEvent } from "@autopilot/contracts";
import fixture from "../../../../packages/contracts/src/fixtures/workstream-events.json" with { type: "json" };

const at = (seq: number) => new Date(Date.UTC(2026, 10, 9, 12, 0, seq % 60)).toISOString();

function event(seq: number, type: string, payload: Record<string, unknown>, runId: string | null = "run_3"): StoredEvent {
  return { seq, workstreamId: "ws_fixture", runId, type, payload, actorId: "agent", createdAt: at(seq) };
}

/**
 * The contracts workstream fixture plus every system line and run status the
 * Activity tab renders, so a parity snapshot covers all of renderEvent.
 */
export const PARITY_EVENTS: StoredEvent[] = [
  ...(fixture.events as StoredEvent[]),
  event(1001, "workstream.imported", { source: "conductor", workspaceName: "ws", branch: "feat/x", state: "open" }, null),
  event(1002, "user.message", { text: "Try again with **tests**", attachments: [] }),
  event(1003, "agent.thinking", { text: "Considering\n- the failure" }),
  event(1004, "tool.call", { name: "bash", ok: false, output: "a\nb" }),
  event(1005, "run.failed", { error: "boom" }),
  event(1006, "approval.resolved", { decision: "approved" }),
  event(1007, "run.stalled", { reason: "no heartbeat" }),
  event(1008, "run.cancelled", { reason: "user" }),
  event(1009, "workstream.integrated", { branch: "main" }, null),
  event(1010, "workstream.archived", {}, null),
  event(1011, "workstream.unarchived", {}, null),
  event(1012, "custom.thing", { x: 1 }, null),
  event(1013, "run.progress", { message: "Wrapping up", step: 3 }),
  event(1014, "file.changed", { path: "src/b.ts", additions: 2, deletions: 1 }),
];
