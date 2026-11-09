import { z } from "zod";

export const PlanningSettingsSchema = z.object({
  autonomy: z.enum(["review", "board", "delegate"]).default("review"),
  workerAdapter: z.string().max(80).optional(),
  workerModel: z.string().max(160).optional(),
  adapter: z.string().max(80).optional(),
  model: z.string().max(160).optional(),
  instructions: z.string().max(6000).optional(),
  maxWorkers: z.number().int().min(1).max(8).default(2),
});
export type PlanningSettings = z.infer<typeof PlanningSettingsSchema>;
export const PlanningFocusSchema = z.object({
  panel: z.enum(["plan", "board", "workers", "task", "decision"]),
  taskId: z.string().min(1).max(120).optional(),
  workstreamId: z.string().min(1).max(120).optional(),
  actionId: z.string().min(1).max(120).optional(),
  reason: z.string().trim().min(1).max(500),
}).refine(v => v.panel !== "task" || Boolean(v.taskId), "A task panel requires taskId");
export type PlanningFocus = z.infer<typeof PlanningFocusSchema>;
export const PlanningActionSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("create_task"), title: z.string().trim().min(1).max(300), objective: z.string().max(30000).default(""), status: z.enum(["backlog", "planned"]).default("backlog") }),
  z.object({ kind: z.literal("update_task"), taskId: z.string().min(1), title: z.string().trim().min(1).max(300).optional(), objective: z.string().max(30000).optional(), status: z.enum(["backlog", "planned", "in_progress", "in_review", "done", "cancelled"]).optional() }),
  z.object({ kind: z.literal("delegate"), taskId: z.string().min(1), objective: z.string().trim().min(1).max(30000), repoId: z.string().optional(), risk: z.enum(["low", "medium", "high", "critical"]).default("low") }),
]);
export type PlanningActionInput = z.infer<typeof PlanningActionSchema>;
export interface PlanningConversation { id: string; projectId: string; title: string; updatedAt: string }
export interface PlanningEvent { seq: number; turnId: string | null; type: string; payload: Record<string, any>; createdAt: string }
export interface PlanningAction { id: string; conversationId: string; action: PlanningActionInput; reason: string; status: "pending" | "applying" | "applied" | "failed" | "dismissed"; result: Record<string, any> | null; createdAt: string }
export interface PlanningTurn { id: string; status: "queued" | "running" | "completed" | "failed" | "cancelled"; adapter: string; error: string | null }
export interface PlanningPlan { body: string; revision: number; updatedAt: string }
export interface PlanningDetail { plan: PlanningPlan | null; conversation: PlanningConversation; events: PlanningEvent[]; hasMoreEvents?: boolean; actions: PlanningAction[]; turn: PlanningTurn | null; settings: PlanningSettings }
