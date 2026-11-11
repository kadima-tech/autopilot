import type { ChatEntry } from "@autopilot/contracts";
import { SystemNote } from "../entries/SystemNote";

/** The timeline record of an approval; the actionable prompt is `ApprovalCard`. */
export function ApprovalNote({ entry, data }: { entry: ChatEntry; data: Record<string, any> }) {
  const resolved = entry.eventType ? entry.eventType === "approval.resolved" : "decision" in data;
  return resolved ? (
    <SystemNote>
      <span>Approval {data.decision}</span>
    </SystemNote>
  ) : (
    <SystemNote>
      <span style={{ color: "var(--amber)" }}>{data.title}</span>
    </SystemNote>
  );
}
