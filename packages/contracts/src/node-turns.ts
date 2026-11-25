import { z } from "zod";

/**
 * What a node turn's handler receives when the worker finishes.
 *
 * `output` is the JSON file the lease asked the harness to write, parsed and
 * not interpreted: the container decides what the object means.
 */
export const NodeTurnResultSchema = z.object({
  turnId: z.string().min(1).max(80),
  projectId: z.string().min(1).max(80),
  agent: z.string().min(1).max(160),
  workstreamId: z.string().min(1).max(80).nullable(),
  status: z.enum(["completed", "failed", "cancelled"]),
  summary: z.string().max(8000).nullable(),
  error: z.string().max(8000).nullable(),
  output: z.unknown().nullable(),
});

export type NodeTurnResult = z.infer<typeof NodeTurnResultSchema>;
