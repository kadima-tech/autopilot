import type { StoredEvent } from "@autopilot/contracts";

/**
 * Pure transcript shaping for chat timelines. Nothing here renders, so every
 * surface (workstream, planning, design) can share the same grouping rules.
 */

export function clock(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

/**
 * The first task row is the objective the workstream opened with, unless a user
 * message came first: an imported transcript's prompt is already a
 * user.message, and so is the message that triggered a follow-up task.
 */
export function firstTaskPromptSeq(events: StoredEvent[]): number | null {
  const task = events.find((event) => event.type === "task.created");
  if (!task) return null;
  const earlierMessage = events.find(
    (event) => event.type === "user.message" && event.seq < task.seq,
  );
  return earlierMessage ? null : task.seq;
}

export function taskPromptText(payload: Record<string, any>): string {
  return String(payload.objective ?? "").trim() || String(payload.title ?? "").trim();
}

export type TimelineItem =
  | { kind: "event"; event: StoredEvent }
  | { kind: "thinking"; events: StoredEvent[] };

/** Folds consecutive reasoning events of one run into a single thinking item. */
export function groupTimeline(events: StoredEvent[]): TimelineItem[] {
  const items: TimelineItem[] = [];
  for (const event of events) {
    if (event.type === "agent.thinking") {
      const previous = items[items.length - 1];
      if (previous?.kind === "thinking" && previous.events[0]?.runId === event.runId) {
        previous.events.push(event);
      } else {
        items.push({ kind: "thinking", events: [event] });
      }
      continue;
    }
    items.push({ kind: "event", event });
  }
  return items;
}

export type ActivityItem =
  | { kind: "event"; event: StoredEvent }
  | { kind: "group"; id: string; events: StoredEvent[]; live: boolean };

export type ActivityGroup = Extract<ActivityItem, { kind: "group" }>;

/**
 * Events the model emits *while* it works, rather than things it has to say.
 *
 * These are folded into one burst so a long run reads as a single changing
 * line. A message, an approval, or a terminal event ends the burst: it either
 * needs the user or is the model's answer, so it must not scroll away.
 */
const ACTIVITY_EVENT_TYPES = new Set([
  "run.progress",
  // Emitted by harnesses that surface reasoning; older branches simply never
  // see this type, but it belongs on the rolling line when it does arrive.
  "agent.thinking",
  "tool.call",
  "file.changed",
  "git.commit",
  "test.result",
]);

export function isActivityEvent(event: StoredEvent): boolean {
  return ACTIVITY_EVENT_TYPES.has(event.type);
}

export function condenseActivity(events: StoredEvent[], runStreaming: boolean): ActivityItem[] {
  const items: ActivityItem[] = [];
  let group: ActivityGroup | null = null;

  for (const event of events) {
    if (!isActivityEvent(event)) {
      group = null;
      items.push({ kind: "event", event });
      continue;
    }

    if (!group) {
      group = {
        kind: "group",
        // Pinned to the first event so expanding the burst survives every new
        // event appended to it.
        id: `activity:${event.runId ?? "none"}:${event.seq}`,
        events: [],
        live: false,
      };
      items.push(group);
    }
    group.events.push(event);
  }

  // Only the trailing burst is still happening. Earlier bursts were ended by a
  // message or lifecycle event and are finished for good.
  if (group && runStreaming) group.live = true;
  return items;
}

export function countLabel(count: number): string {
  return `${count} action${count === 1 ? "" : "s"}`;
}

/**
 * Streamed reasoning arrives as many small events. They are one thing the model
 * did, not one per delta, so the burst is counted as a single action.
 */
export function activityCount(events: StoredEvent[]): number {
  let count = 0;
  let thinking = false;
  for (const event of events) {
    if (event.type === "agent.thinking") thinking = true;
    else count += 1;
  }
  return count + (thinking ? 1 : 0);
}

export function summarizeActivity(events: StoredEvent[]): string {
  // A file can be reported when it is written and again when it is committed;
  // count paths rather than events so the summary does not inflate the change.
  const files = new Set<string>();
  let commits = 0;
  let tests = 0;
  let failedTests = 0;

  for (const event of events) {
    const payload = event.payload as Record<string, any>;
    if (event.type === "file.changed") {
      const file = String(payload.path ?? "").trim();
      if (file) files.add(file);
    } else if (event.type === "git.commit") commits += 1;
    else if (event.type === "test.result") {
      tests += 1;
      if (payload.status === "failed") failedTests += 1;
    }
  }

  const parts = [countLabel(activityCount(events))];
  if (files.size > 0) parts.push(`${files.size} file${files.size === 1 ? "" : "s"}`);
  if (commits > 0) parts.push(`${commits} commit${commits === 1 ? "" : "s"}`);
  if (tests > 0) {
    parts.push(
      failedTests > 0
        ? `${tests} test${tests === 1 ? "" : "s"}, ${failedTests} failed`
        : `${tests} test${tests === 1 ? "" : "s"} passed`,
    );
  }
  return parts.join(" · ");
}

export function formatDuration(from: string, to: string): string {
  const start = new Date(from).getTime();
  const end = new Date(to).getTime();
  if (!Number.isFinite(start) || !Number.isFinite(end) || end <= start) return "";
  const seconds = Math.max(1, Math.round((end - start) / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  if (minutes < 60) return rest ? `${minutes}m ${rest}s` : `${minutes}m`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}
