import { z } from "zod";
import type { PmReport } from "./pm-reports";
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
