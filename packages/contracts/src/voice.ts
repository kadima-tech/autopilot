import { z } from "zod";

/** The voice conversation is this chat on the supervisor surface, beside the Head of Product's. */
export const VOICE_CHAT_ID = "voice";

export const VoiceTargetKind = z.enum(["project", "board", "task", "workstream", "decision", "approval", "design", "settings", "needs-you"]);
export type VoiceTargetKind = z.infer<typeof VoiceTargetKind>;

const TargetId = z.string().min(1).max(200);
const TARGET_ID_FIELDS = ["projectId", "taskId", "workstreamId", "conversationId", "actionId", "approvalId"] as const;
type VoiceTargetIdField = (typeof TARGET_ID_FIELDS)[number];

/** The ids a client must send for each kind; the server fills in a missing parent (a workstream's or approval's project). */
export const VOICE_TARGET_REQUIRED: Record<VoiceTargetKind, readonly VoiceTargetIdField[]> = {
  project: ["projectId"],
  board: ["projectId"],
  task: ["projectId", "taskId"],
  workstream: ["workstreamId"],
  decision: ["projectId", "conversationId", "actionId"],
  approval: ["workstreamId", "approvalId"],
  design: ["projectId", "taskId"],
  settings: [],
  "needs-you": [],
};

/** Something in the app the voice agent talks about, navigates to or decides on. */
export const VoiceTargetSchema = z
  .object({
    kind: VoiceTargetKind,
    projectId: TargetId.optional(),
    taskId: TargetId.optional(),
    workstreamId: TargetId.optional(),
    conversationId: TargetId.optional(),
    actionId: TargetId.optional(),
    approvalId: TargetId.optional(),
  })
  .superRefine((target, ctx) => {
    for (const field of VOICE_TARGET_REQUIRED[target.kind]) {
      if (!target[field]) ctx.addIssue({ code: "custom", path: [field], message: `A ${target.kind} target requires ${field}` });
    }
  });
export type VoiceTarget = z.infer<typeof VoiceTargetSchema>;

export const VoiceOrigin = z.enum(["user", "system"]);
export type VoiceOrigin = z.infer<typeof VoiceOrigin>;

/** `POST /api/voice/messages`: a transcribed command, or a notice the app raises itself about `about`. */
export const VoiceMessage = z.object({
  text: z.string().trim().min(1).max(20000),
  requestKey: z.string().min(1).max(200),
  origin: VoiceOrigin.optional(),
  about: VoiceTargetSchema.optional(),
});
export type VoiceMessage = z.infer<typeof VoiceMessage>;

/** The `ui.focus` chat event: the app navigates to `target` and highlights it. */
export interface VoiceFocus {
  target: VoiceTarget;
  reason: string;
}
