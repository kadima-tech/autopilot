import type { ReactNode } from "react";

/** A compact status line: lifecycle, routing and other non-conversational events. */
export function SystemNote({ children }: { children: ReactNode }) {
  return <div className="event-line">{children}</div>;
}
