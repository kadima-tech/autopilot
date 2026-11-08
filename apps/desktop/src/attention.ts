/**
 * Attention is the one state that should be able to interrupt the user, so it
 * is treated as a small, pure data problem rather than being scattered through
 * the Electron calls.
 *
 * The control plane already derives attention items from the event log; this
 * module only compares consecutive snapshots. Keeping the comparison pure is
 * what lets the "don't notify twice / do notify again after resolution" rules
 * be tested without a window, a notification daemon, or a server.
 */

export type AttentionSeverity = "urgent" | "normal" | "low";

export interface AttentionItemLike {
  id: string;
  workstreamId: string;
  dedupeKey: string;
  kind: string;
  severity: AttentionSeverity;
  title: string;
  detail: string;
  action: string;
  createdAt?: string;
}

export interface WorkstreamLike {
  id: string;
  title: string;
  attentions: AttentionItemLike[];
}

export interface SnapshotLike {
  workstreams: WorkstreamLike[];
}

/** A flattened, snapshot-independent attention row. */
export interface AttentionRecord {
  /** Stable identity across snapshots: a workstream + the item's dedupe key. */
  key: string;
  id: string;
  workstreamId: string;
  workstreamTitle: string;
  kind: string;
  severity: AttentionSeverity;
  title: string;
  detail: string;
  action: string;
  createdAt: string;
}

export interface AttentionChange {
  /** True once a baseline snapshot has been observed. Before that, `added` is empty. */
  initialized: boolean;
  active: AttentionRecord[];
  added: AttentionRecord[];
  removed: AttentionRecord[];
}

export interface NotificationCopy {
  title: string;
  subtitle: string;
  body: string;
  urgency: "normal" | "critical" | "low";
}

const SEVERITY_RANK: Record<AttentionSeverity, number> = {
  urgent: 0,
  normal: 1,
  low: 2,
};

function severity(value: unknown): AttentionSeverity {
  return value === "urgent" || value === "low" ? value : "normal";
}

function text(value: unknown, fallback = ""): string {
  return typeof value === "string" && value.trim() ? value.trim() : fallback;
}

/**
 * Flatten the snapshot's per-workstream attention arrays.
 *
 * The key includes the workstream id because a dedupe key is only unique within
 * one workstream's event stream. Duplicate rows are collapsed, and the result
 * is ordered the way a person scans it: urgent first, then oldest first.
 */
export function collectAttentions(snapshot: SnapshotLike | null | undefined): AttentionRecord[] {
  const byKey = new Map<string, AttentionRecord>();
  for (const workstream of snapshot?.workstreams ?? []) {
    if (!workstream) continue;
    const workstreamTitle = text(workstream.title, "Untitled workstream");
    for (const item of workstream.attentions ?? []) {
      if (!item) continue;
      const id = text(item.id) || text(item.dedupeKey);
      if (!id) continue;
      const key = `${workstream.id}:${text(item.dedupeKey) || id}`;
      const itemSeverity = severity(item.severity);
      byKey.set(key, {
        key,
        id,
        workstreamId: workstream.id,
        workstreamTitle,
        kind: text(item.kind, "attention"),
        severity: itemSeverity,
        title: text(item.title, "Needs attention"),
        detail: text(item.detail),
        action: text(item.action, "inspect"),
        createdAt: text(item.createdAt),
      });
    }
  }

  return [...byKey.values()].sort((a, b) => {
    const rank = SEVERITY_RANK[a.severity] - SEVERITY_RANK[b.severity];
    if (rank !== 0) return rank;
    if (a.createdAt && b.createdAt && a.createdAt !== b.createdAt) {
      return a.createdAt < b.createdAt ? -1 : 1;
    }
    return a.title.localeCompare(b.title);
  });
}

/**
 * Compare the current attention set with the last one.
 *
 * `null` means "this is the first successful snapshot". Existing attention is
 * not new work, so it establishes the baseline without producing a burst of
 * notifications on launch. Resolution removes a key, which means a genuinely
 * new occurrence of the same blocker can notify again later.
 */
export function diffAttention(
  previous: AttentionRecord[] | null,
  current: AttentionRecord[],
): AttentionChange {
  if (previous === null) {
    return { initialized: false, active: current, added: [], removed: [] };
  }

  const previousKeys = new Set(previous.map((item) => item.key));
  const currentKeys = new Set(current.map((item) => item.key));
  return {
    initialized: true,
    active: current,
    added: current.filter((item) => !previousKeys.has(item.key)),
    removed: previous.filter((item) => !currentKeys.has(item.key)),
  };
}

function short(value: string, max: number): string {
  const clean = value.replace(/\s+/g, " ").trim();
  return clean.length <= max ? clean : `${clean.slice(0, max - 1)}…`;
}

const DEFAULT_DETAIL: Record<string, string> = {
  approval: "An approval is waiting.",
  failure: "A run needs a retry.",
  clarification: "The agent needs an answer.",
  review: "A change is ready for review.",
};

/** One notification per poll, even when several items arrive together. */
export function notificationFor(added: AttentionRecord[]): NotificationCopy | null {
  if (added.length === 0) return null;

  const urgent = added.some((item) => item.severity === "urgent");
  if (added.length === 1) {
    const item = added[0]!;
    return {
      title: short(item.title, 90),
      subtitle: short(item.workstreamTitle, 90),
      body: short(item.detail || DEFAULT_DETAIL[item.kind] || "Open Autopilot to review it.", 180),
      urgency: urgent ? "critical" : "normal",
    };
  }

  const lines = added
    .slice(0, 3)
    .map((item) => `• ${short(item.workstreamTitle, 38)}: ${short(item.title, 54)}`);
  if (added.length > 3) lines.push(`and ${added.length - 3} more`);

  return {
    title: `${added.length} items need attention`,
    subtitle: "Autopilot",
    body: lines.join("\n"),
    urgency: urgent ? "critical" : "normal",
  };
}

export function windowTitle(active: number): string {
  if (active <= 0) return "Autopilot";
  return `Autopilot — ${active} ${active === 1 ? "needs" : "need"} attention`;
}

export function badgeText(active: number): string {
  if (active <= 0) return "";
  return active > 99 ? "99+" : String(active);
}
