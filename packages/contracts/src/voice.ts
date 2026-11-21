import { z } from "zod";
import { enabledContributions, type WorkspaceConfig } from "./workspace";

/** The voice conversation is this chat on the supervisor surface, beside the Head of Product's. */
export const VOICE_CHAT_ID = "voice";

export const VoiceTargetKind = z.enum([
  "project", "board", "task", "workstream", "decision", "approval", "design", "settings", "needs-you",
  "notes", "head-of-product", "settings-section", "view",
]);
export type VoiceTargetKind = z.infer<typeof VoiceTargetKind>;

const TargetId = z.string().min(1).max(200);
type VoiceTargetField = "projectId" | "taskId" | "workstreamId" | "conversationId" | "actionId" | "approvalId" | "section" | "screen";

/** The fields a client must send for each kind; the server fills in a missing parent (a workstream's or approval's project). */
export const VOICE_TARGET_REQUIRED: Record<VoiceTargetKind, readonly VoiceTargetField[]> = {
  project: ["projectId"],
  board: ["projectId"],
  task: ["projectId", "taskId"],
  workstream: ["workstreamId"],
  decision: ["projectId", "conversationId", "actionId"],
  approval: ["workstreamId", "approvalId"],
  design: ["projectId", "taskId"],
  settings: [],
  "needs-you": [],
  notes: ["projectId"],
  "head-of-product": [],
  "settings-section": ["section"],
  view: ["screen"],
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
    /** A section of the app's Settings, by its layout id (`voice`, `accounts`). */
    section: z.string().min(1).max(80).optional(),
    /** One of the app's views, by its layout id (`engineering`, `planning`). */
    screen: z.string().min(1).max(80).optional(),
    /** A tab of `screen`, by its contribution id (`board`, `notes`). */
    tab: z.string().min(1).max(80).optional(),
  })
  .superRefine((target, ctx) => {
    for (const field of VOICE_TARGET_REQUIRED[target.kind]) {
      if (!target[field]) ctx.addIssue({ code: "custom", path: [field], message: `A ${target.kind} target requires ${field}` });
    }
  });
export type VoiceTarget = z.infer<typeof VoiceTargetSchema>;

export const VoiceOrigin = z.enum(["user", "system"]);
export type VoiceOrigin = z.infer<typeof VoiceOrigin>;

/** What the app is showing when the user speaks, so "this ticket" and "the board" have something to refer to. */
export const VoiceView = z.object({
  /** The view on show, by its layout id (`engineering`, `planning`, `design`, `projects`). */
  screen: z.string().min(1).max(80),
  projectId: TargetId.optional(),
  workstreamId: TargetId.optional(),
  taskId: TargetId.optional(),
  tab: z.string().min(1).max(80).optional(),
  conversationId: TargetId.optional(),
});
export type VoiceView = z.infer<typeof VoiceView>;

/** `POST /api/voice/messages`: a transcribed command, or a notice the app raises itself about `about`. */
export const VoiceMessage = z.object({
  text: z.string().trim().min(1).max(20000),
  requestKey: z.string().min(1).max(200),
  origin: VoiceOrigin.optional(),
  about: VoiceTargetSchema.optional(),
  view: VoiceView.optional(),
});
export type VoiceMessage = z.infer<typeof VoiceMessage>;

/** Which tier answered a voice message: 0 without a model, 1 through one Jev decision, 2 through the harness agent. */
export type VoiceTier = 0 | 1 | 2;

/** Why a voice message went to the harness agent instead of a fast tier. `jev_failed` is followed by `:<code>`. */
export const VOICE_ROUTE_REASONS = ["no_key", "jev_failed", "jev_escalated", "low_confidence", "system_notice", "no_fast_match"] as const;

/** The `voice.route` chat event: the routing facts of a tier 2 turn, which its final message's `via` repeats. */
export interface VoiceRoute {
  reason: string;
  /** With `low_confidence`: how sure Jev was, and what it needed to be. */
  confidence?: number | null;
  threshold?: number;
}

/** On a voice chat's final `agent.message`: the tier that answered, how long the answer took and, for tier 2, why it got there. */
export interface VoiceVia extends Partial<VoiceRoute> {
  tier: VoiceTier;
  ms: number;
}

/** Words that carry no meaning in a command ("Okay, open the board please" is "open the board"). */
export const VOICE_FILLER = ["please", "okay", "ok", "um", "uh", "well", "hey", "autopilot", "thanks"] as const;

/** What people call a view when its title is not the word they use, by the view's layout id. */
export const VOICE_VIEW_SYNONYMS: Record<string, readonly string[]> = {
  engineering: ["work", "workstreams"],
  planning: ["plan", "pm", "project manager"],
  design: ["designs"],
  canvas: ["canvases", "flows"],
  projects: ["project list", "portfolio"],
};

/**
 * What voice says in the same words whether the app or the server answers, with `{…}` for what the speaker fills
 * in. A target's sentence names it; "Showing …" is that sentence with its first letter lowered. `view` and `tab`
 * are said as they are.
 */
export const VOICE_SENTENCES = {
  project: "The project {project}.",
  board: "The board of {project}.",
  notes: "The notes of {project}.",
  "head-of-product": "The Head of Product.",
  settings: "The settings.",
  "settings-section": "The {section} settings.",
  task: "The ticket {ticket} in {project}, status {status}.",
  view: "Opening {screen}.",
  tab: "Opening {tab} in {screen}.",
  attention: 'Workstream "{workstream}" in {project} needs you ({kind}): {detail}',
  "pending-none": "Nothing is waiting on you.",
  "pending-one": "One thing is waiting on you.",
  "pending-many": "{count} things are waiting on you.",
  "pending-more": "And {count} more.",
} as const;

/** How many waiting items are said one by one before "and N more". */
export const VOICE_PENDING_SPOKEN = 3;

/** `VOICE_SENTENCES[kind]` with its `{…}` filled in. */
export function voiceSentence(kind: keyof typeof VOICE_SENTENCES, values: Record<string, string> = {}): string {
  return VOICE_SENTENCES[kind].replace(/\{(\w+)\}/g, (_, name: string) => values[name] ?? "");
}

/** One of the app's views as voice can open it, with the tabs the layout gives it. */
export interface VoiceScreen {
  id: string;
  title: string;
  /** What the view is for, from its plugin. */
  description: string;
  placement: string;
  tabs: { id: string; title: string }[];
}

/** The views a `view` target may name: the effective layout's views, each with the tabs in its plugin's slots. */
export function voiceScreens(workspace: Pick<WorkspaceConfig, "plugins" | "resolved">): VoiceScreen[] {
  const available = enabledContributions(workspace.plugins);
  return workspace.resolved.views.map((view) => {
    const owner = view.contribution.split("/")[0]!;
    const tabs: VoiceScreen["tabs"] = [];
    for (const [slot, entries] of Object.entries(workspace.resolved.slots)) {
      if (slot.split("/")[0] !== owner) continue;
      for (const entry of entries) {
        const tab = available.get(entry);
        if (tab?.kind === "tab" && !tabs.some((known) => known.id === tab.id)) tabs.push({ id: tab.id, title: tab.title });
      }
    }
    return {
      id: view.id,
      title: view.title ?? available.get(view.contribution)?.title ?? view.id,
      description: workspace.plugins.find((plugin) => plugin.manifest.id === owner)?.manifest.description ?? "",
      placement: view.placement,
      tabs,
    };
  });
}

/** Why a `view` target cannot be shown, or null when the layout has its screen and tab. */
export function voiceScreenProblem(screens: readonly VoiceScreen[], target: { screen?: string; tab?: string }): string | null {
  const screen = screens.find((candidate) => candidate.id === target.screen);
  if (!screen) return `There is no view "${target.screen ?? ""}"`;
  if (target.tab && !screen.tabs.some((tab) => tab.id === target.tab)) return `The ${screen.title} view has no tab "${target.tab}"`;
  return null;
}

/** The `ui.focus` chat event: the app navigates to `target` and highlights it. */
export interface VoiceFocus {
  target: VoiceTarget;
  reason: string;
}
