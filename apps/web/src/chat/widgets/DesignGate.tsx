export interface DesignGateData {
  /** "gate", "handoff" or "error"; it picks the note's style and an error is announced as an alert. */
  kind: string;
  body: string;
}

import type { ChatEntry } from "@autopilot/contracts";
import { ErrorText } from "../../components/ErrorText";

export function DesignGate({ data }: { data: DesignGateData }) {
  return <div className={`design-system-note design-system-note-${data.kind}`} role={data.kind === "error" ? "alert" : "status"}>
    {data.kind === "error" ? <ErrorText text={data.body} /> : <span>{data.body}</span>}
  </div>;
}

/**
 * The error the surface already shows in its banner is not repeated in the
 * transcript: the failed run's note keeps only its "The … run failed." line.
 */
export function withoutBannerError<T extends ChatEntry>(entries: T[], banner: string | null | undefined): T[] {
  const shown = banner?.trim();
  if (!shown) return entries;
  let changed = false;
  const next = entries.map((entry) => {
    const data = entry.widget?.type === "error" ? entry.widget.data as Partial<DesignGateData> | undefined : undefined;
    if (typeof data?.body !== "string" || !data.body.includes(shown)) return entry;
    changed = true;
    const body = data.body.replace(shown, "").trim() || "The run failed.";
    return { ...entry, widget: { ...entry.widget!, data: { ...data, body } } };
  });
  return changed ? next : entries;
}
