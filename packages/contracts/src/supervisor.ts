import { z } from "zod";
import type { PmReport } from "./pm-reports";

/** The operator's portfolio. This does not grant a runtime or a PM portfolio access. */
export const SUPERVISOR_ID = "head-of-product";
export const SUPERVISOR_LIMITS = "I consolidate PM reports and route your instructions to a named project manager. I do not do engineering, approve requests, merge, deploy or change project autonomy. A queued instruction is not a completed outcome.";
export const SupervisorMessage = z.object({
  text: z.string().trim().min(1).max(20000),
  requestKey: z.string().min(1).max(200),
  projectId: z.string().min(1).optional(),
  sourceSeq: z.number().int().positive().optional(),
}).refine(value => !value.sourceSeq || !!value.projectId, "An escalation reply needs its originating project");
export type SupervisorMessage = z.infer<typeof SupervisorMessage>;
export type ProjectCondition = "healthy" | "at_risk" | "blocked" | "needs_decision" | "unknown";
export interface SupervisorReport {
  seq: number;
  conversationId: string;
  report: PmReport;
  /** Derived from current work/attention, rather than the historical report's disposition. */
  unresolved: boolean;
}
/**
 * One of a project's major initiatives as the Head of Product tracks it: the
 * outcome and where it stands, one level above the PM's view. Items, phases
 * and evidence (the technical detail) stay with the project's PM.
 */
export interface SupervisorInitiative {
  id: string;
  title: string;
  summary: string;
  owner: string;
  status: string;
  statusLabel: string;
  tone: string;
  /** One line on what is still open. */
  headline: string;
  updatedAt: string;
}
/** How long an initiative's summary is in the portfolio; the PM holds the whole text. */
export const SUPERVISOR_INITIATIVE_SUMMARY_MAX = 280;
export interface SupervisorProject {
  id: string;
  name: string;
  stage: string;
  conversationId: string | null;
  conditions: ProjectCondition[];
  reports: SupervisorReport[];
  activeWork: number;
  sourceAt: string | null;
  coverage: "current" | "older" | "missing" | "partial";
  /** Open major initiatives, most recently changed first. */
  initiatives: SupervisorInitiative[];
  /** How many initiatives were signed off; they are not listed. */
  initiativesSignedOff: number;
}
export interface SupervisorDelegation {
  seq: number;
  projectId: string;
  projectName: string;
  conversationId: string;
  turnId: string;
  text: string;
  sourceSeq: number | null;
  createdAt: string;
  state: "queued" | "acknowledged" | "responded" | "failed" | "cancelled";
  response: string | null;
}
export interface SupervisorOverview {
  readAt: string;
  limits: string;
  projects: SupervisorProject[];
  attentionCount: number;
  delegations: SupervisorDelegation[];
}

/** Health and lifecycle stage are separate; decision and blocked may coexist. */
export function projectConditions(input: {
  reports: SupervisorReport[];
  blocked: boolean;
  failed: boolean;
  needsDecision: boolean;
  coverageKnown?: boolean;
}): ProjectCondition[] {
  const conditions: ProjectCondition[] = [];
  if (input.blocked) conditions.push("blocked");
  if (input.needsDecision) conditions.push("needs_decision");
  if (input.failed) conditions.push("at_risk");
  if (!conditions.length) conditions.push(input.reports.length && input.coverageKnown !== false ? "healthy" : "unknown");
  return conditions;
}

export function supervisorStatusText(overview: SupervisorOverview): string {
  if (!overview.projects.length) return "No projects are visible in this control plane yet. Create a project to begin.";
  const lines = overview.projects.map(p => {
    const reports = p.reports.map(r => `  PM: ${r.report.text} (source ${r.report.occurredAt})`).join("\n");
    const initiatives = p.initiatives.map(i => `  Initiative: ${i.title} — ${i.statusLabel}${i.headline ? ` (${i.headline})` : ""}`).join("\n");
    return `${p.name} — ${p.conditions.join(", ").replaceAll("_", " ")} · stage ${p.stage} · ${p.activeWork} active · ${p.coverage} source coverage\n${reports || "  No PM report yet; health is unknown."}${initiatives ? `\n${initiatives}` : ""}`;
  });
  return `${overview.attentionCount} project(s) need attention. Read at ${overview.readAt}. These are the latest source reports, not a claim of real-time health.\n\n${lines.join("\n\n")}\n\n${SUPERVISOR_LIMITS}\nChoose a project destination to delegate a task or reply to a PM escalation. Portfolio messages request a consolidated report; they do not broadcast instructions.`;
}
