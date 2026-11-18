import { z } from "zod";
import { Id } from "./attachments";

/**
 * This module is imported as `@autopilot/contracts/discovery`, not through the
 * package index: the types reach clients through `ProjectTaskCard`, and the
 * one command (`projectTask.decideDiscovery`) is declared with the others.
 *
 * Discovery: the first phase of an engineering run.
 *
 * When an engineering ticket starts, the agent inspects the system before it
 * writes code, records what it found on the ticket and reaches one conclusion:
 * proceed (the run continues into implementation), split (the run stops and the
 * user decides) or blocked (it could not see what it needs to judge). The
 * record lives on the ticket, so the board, the ticket page and the run
 * conversation read one state.
 */
export const DISCOVERY_STATUSES = [
  "discovering",
  "blocked",
  "proceed",
  "split_proposed",
  "risk_accepted",
  "split_recorded",
] as const;
export type DiscoveryStatus = (typeof DISCOVERY_STATUSES)[number];

/** States in which nothing may be implemented: the run waits on the user. */
export const DISCOVERY_OPEN_STATUSES: readonly DiscoveryStatus[] = ["blocked", "split_proposed"];

export const DISCOVERY_PACKAGES_MAX = 8;
export const DISCOVERY_LIST_MAX = 20;
export const DISCOVERY_ITEM_MAX = 1000;
export const DISCOVERY_PACKAGE_TITLE_MAX = 200;
export const DISCOVERY_PACKAGE_RISK_MAX = 2000;

export interface DiscoveryPackage {
  title: string;
  /** The risk this package removes. */
  risk: string;
}

export type DiscoveryDecisionKind = "split" | "accept_risk";

/** What the user decided, by whom and when. Stays on the ticket. */
export interface ProjectTaskDiscoveryDecision {
  kind: DiscoveryDecisionKind;
  decidedBy: string;
  decidedAt: string;
  /** The risks the user accepted; empty for a split. */
  accepted: string[];
  /** The packages recorded as tickets; empty when the risk was accepted. */
  packages: DiscoveryPackage[];
  /** The tickets the split created, in package order. */
  createdTaskIds: string[];
}

/** A ticket's discovery result, as the board and the ticket page read it. */
export interface ProjectTaskDiscovery {
  status: DiscoveryStatus;
  /** What the agent inspected. */
  inspected: string[];
  /** What it could not inspect; a proceed recommendation requires this to be empty. */
  couldNotInspect: string[];
  risks: string[];
  summary: string;
  /** Null until the agent can inspect: no recommendation is recorded on an unverified picture. */
  recommendation: "proceed" | "split" | null;
  /** The access that is missing, when blocked. */
  missingAccess: string | null;
  /** The proposed split, with the risk each package removes. */
  packages: DiscoveryPackage[];
  decision: ProjectTaskDiscoveryDecision | null;
  workstreamId: string | null;
  updatedAt: string;
  /** The state in words: one wording for the board, the ticket and the conversation. */
  label: string;
  /** True while the run waits on the user and nothing may be implemented. */
  open: boolean;
}

const text = (max: number) => z.string().trim().min(1).max(max);
const list = z.array(text(DISCOVERY_ITEM_MAX)).max(DISCOVERY_LIST_MAX);

export const DiscoveryPackageSchema = z.object({
  title: text(DISCOVERY_PACKAGE_TITLE_MAX),
  risk: text(DISCOVERY_PACKAGE_RISK_MAX),
});

/** What the engineering agent records with `autopilot discovery record`. */
export const DiscoveryRecordSchema = z.object({
  recommendation: z.enum(["proceed", "split", "blocked"]),
  summary: z.string().trim().max(4000).default(""),
  inspected: list.default([]),
  couldNotInspect: list.default([]),
  risks: list.default([]),
  missingAccess: z.string().trim().max(DISCOVERY_ITEM_MAX).optional(),
  packages: z.array(DiscoveryPackageSchema).max(DISCOVERY_PACKAGES_MAX).default([]),
});
export type DiscoveryRecordInput = z.infer<typeof DiscoveryRecordSchema>;

/** A user's decision on an open split recommendation (`projectTask.decideDiscovery`). */
export const DiscoveryDecisionSchema = z.object({
  taskId: Id,
  decision: z.enum(["split", "accept_risk"]),
  /** For a split: the packages to create, as suggested or adjusted. Empty means as suggested. */
  packages: z.array(DiscoveryPackageSchema).max(DISCOVERY_PACKAGES_MAX).default([]),
});

/** The words the ticket, the board and the conversation share for a state. */
export const DISCOVERY_STATE_LABELS: Record<DiscoveryStatus, string> = {
  discovering: "Discovering",
  blocked: "Needs you · Missing access",
  proceed: "Implementing",
  split_proposed: "Needs you · Decide how to proceed",
  risk_accepted: "Implementing · Risk accepted",
  split_recorded: "Split recorded",
};

/** Whether a recorded discovery stops the run until the user acts. */
export function discoveryIsOpen(discovery: Pick<ProjectTaskDiscovery, "status"> | null | undefined): boolean {
  return discovery != null && DISCOVERY_OPEN_STATUSES.includes(discovery.status);
}

/**
 * The conversation's account of a recorded discovery: what was inspected, what
 * could not be, the risks, and the recommendation with its packages. One text,
 * so the run conversation and the ticket say the same thing.
 */
export function discoveryMessage(discovery: ProjectTaskDiscovery): string {
  const lines: string[] = [`Discovery · ${DISCOVERY_STATE_LABELS[discovery.status]}`];
  if (discovery.summary) lines.push(discovery.summary);
  if (discovery.status === "blocked") {
    lines.push(`Missing access: ${discovery.missingAccess ?? "not named"}`);
    lines.push("The run stopped. No recommendation is recorded and nothing is implemented until it can inspect.");
  }
  if (discovery.inspected.length) lines.push(`Inspected: ${discovery.inspected.join("; ")}`);
  if (discovery.couldNotInspect.length) lines.push(`Could not inspect: ${discovery.couldNotInspect.join("; ")}`);
  if (discovery.risks.length) lines.push(`Risks: ${discovery.risks.join("; ")}`);
  if (discovery.status === "split_proposed") {
    lines.push("Recommendation: split into work packages. Implementation is paused.");
    discovery.packages.forEach((pkg, index) => lines.push(`${index + 1}. ${pkg.title} — removes: ${pkg.risk}`));
    lines.push("Open the ticket to split as suggested, adjust the split, or accept the risk and proceed.");
  }
  return lines.join("\n");
}
