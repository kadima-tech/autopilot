import { z } from "zod";
import { enabledContributions, type WorkspaceConfig } from "./workspace";
import { SUPERVISOR_ID } from "./supervisor";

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

export const VOICE_TOOLS = ["status", "pending", "show", "instruct_pm", "start_work", "stop_work", "decide"] as const;

/**
 * The Head of Product's tools: read any project, direct its PM and ask its PM
 * a question. It never starts, stops or approves anything itself; a PM it
 * instructs acts within that project's own autonomy and approval rules.
 */
export const HEAD_OF_PRODUCT_TOOLS = ["status", "pending", "instruct_pm", "ask_pm"] as const;

/** Every tool a chat on the supervisor surface may hold. */
export type SupervisorTool = (typeof VOICE_TOOLS)[number] | (typeof HEAD_OF_PRODUCT_TOOLS)[number];

export const SUPERVISOR_TOOL_USAGE: Record<SupervisorTool, string> = {
  status:
    'What is going on. No input for the whole portfolio; one project, ticket or workstream by id; or "query" to resolve what the user said (a tracker identifier or part of a title) into candidates: {"query":"COR-4262"} or {"projectId":"<project id>"}',
  pending:
    'Everything waiting on the user (approvals, proposed decisions, requested configuration, blocked or failed work), each with the target to show or decide: {} or {"projectId":"<project id>"}',
  show:
    'Navigate the app to an item and highlight it, with a few words on why: {"target":{"kind":"task","projectId":"<project id>","taskId":"<ticket id>"},"reason":"The ticket you asked about"}. One of the app\'s views, listed under "views" in your context, is {"kind":"view","screen":"<view id>","tab":"<optional tab id>"}',
  instruct_pm:
    'Send an instruction to one project\'s project manager, who acts on it within that project\'s autonomy and approval rules; returns the receipt: {"projectId":"<project id>","text":"Prioritise the login bug this week"}',
  ask_pm:
    'Ask one project\'s project manager a question in an agent-to-agent thread, apart from both of your conversations with the user. The PM\'s reply comes back to you in a later turn that starts by itself: {"projectId":"<project id>","question":"What is the brief for the checkout initiative?"}',
  start_work:
    'Start work on a ticket. Needs the user\'s spoken confirmation; in a project with several repositories it returns the choices until repoId is given: {"projectId":"<project id>","taskId":"<ticket id or identifier>","confirmationKey":"<only on the confirmed second call>"}',
  stop_work:
    'Stop the running work on a workstream. Needs the user\'s spoken confirmation: {"workstreamId":"<workstream id>","confirmationKey":"<only on the confirmed second call>"}',
  decide:
    'Approve or reject a pending decision or approval, using its target from pending. Needs the user\'s spoken confirmation: {"target":{"kind":"approval","workstreamId":"<workstream id>","approvalId":"<approval id>"},"decision":"approve","confirmationKey":"<only on the confirmed second call>"}',
};

/** Which tools each chat on the supervisor surface holds, and the prefix its agent calls them by. */
export const SUPERVISOR_CHAT_TOOLS: Record<string, { prefix: string; tools: readonly SupervisorTool[] }> = {
  [VOICE_CHAT_ID]: { prefix: "voice", tools: VOICE_TOOLS },
  [SUPERVISOR_ID]: { prefix: "supervisor", tools: HEAD_OF_PRODUCT_TOOLS },
};

/** What a voice turn's agent is told before its context, which follows inline as JSON. */
export const VOICE_OBJECTIVE =
  "Answer the latest message in the JSON below. It also holds the conversation so far and the state of every project, so read it before reaching for a tool; use your tools for anything it does not show, and before acting on anything that may have changed.";

export const VOICE_SYSTEM_NOTICE =
  'This message is a system notice raised by the app, not something the user said. Call voice.show on the item in "about", then ask the user one short question about it. Take no other action.';

/** Beside the candidates the fast tiers matched for a voice turn's agent. */
export const VOICE_LIKELY_NOTE =
  "What the user's words most plausibly name, matched before you were asked. A guess: check it with voice.status before acting on it.";
