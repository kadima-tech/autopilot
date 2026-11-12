import type { ChatEntry } from "@autopilot/contracts";
import { SystemNote } from "../entries/SystemNote";

/** A widget no surface registered, or one whose data is unreadable, still shows what it was. */
export function FallbackWidget({ entry }: { entry: ChatEntry }) {
  return (
    <SystemNote>
      <span className="mono">{entry.eventType ?? entry.widget?.type ?? entry.kind}</span>
    </SystemNote>
  );
}
