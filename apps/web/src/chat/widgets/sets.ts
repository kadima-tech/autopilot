import type {
  ChatEntry,
  ChatSurface,
  DesignStage,
  DesignVisualOption,
  ImageOutput,
  NoteRefinementSession,
  PlanningAction,
  PlanningBreakout,
  PlanningEvent,
  PlanningFocus,
} from "@autopilot/contracts";
import type { DiffPayload } from "../../lib/api";
import { planningHistoryEntry } from "../../lib/planning";
import { ApprovalNote } from "./ApprovalNote";
import { BreakoutCard } from "./BreakoutCard";
import { ChangeNote } from "./ChangeNote";
import { DesignAgentMessage, type DesignAgentMessageData } from "./DesignAgentMessage";
import { DesignBrief, type DesignBriefData } from "./DesignBrief";
import { DesignGate, type DesignGateData } from "./DesignGate";
import { DesignOptionsCard, type DesignOptionsCardData } from "./DesignOptionsCard";
import { DesignQuestion } from "./DesignQuestion";
import { DiffWidget } from "./DiffWidget";
import { FileChanged } from "./FileChanged";
import { GitCommit } from "./GitCommit";
import { ImageWidget } from "./ImageWidget";
import { PlanningActionEntry, type PlanningActionEntryData } from "./PlanningActionEntry";
import { PlanningFocusLink } from "./PlanningFocusLink";
import { RefinementCard, type RefinementCardData } from "./RefinementCard";
import { asRecord, defineWidget, type WidgetRegistry } from "./registry";
import { RunProgress } from "./RunProgress";
import { RunStatus, type RunStatusData } from "./RunStatus";
import { TestResult } from "./TestResult";
import { ToolCall } from "./ToolCall";

const RUN_STATUSES = new Set(["completed", "failed", "stalled", "cancelled"]);

function readRunStatus(data: unknown): RunStatusData | null {
  const record = asRecord(data);
  return record && RUN_STATUSES.has(record.status) && asRecord(record.payload) ? (record as RunStatusData) : null;
}

function readImage(data: unknown): { image: ImageOutput | null } | null {
  const record = asRecord(data);
  return record && "image" in record ? { image: (record.image as ImageOutput | null) ?? null } : null;
}

function readDiff(data: unknown): DiffPayload | null {
  const record = asRecord(data);
  return record && typeof record.patch === "string" ? (record as DiffPayload) : null;
}

function readCommit(data: unknown): Record<string, any> | null {
  const record = asRecord(data);
  return record && typeof record.sha === "string" ? record : null;
}

export const engineeringWidgets: WidgetRegistry = {
  "approval": defineWidget(ApprovalNote, asRecord),
  "run.status": defineWidget(RunStatus, readRunStatus),
  "run.progress": defineWidget(RunProgress, asRecord),
  "tool.call": defineWidget(ToolCall, asRecord),
  "diff": defineWidget(DiffWidget, readDiff),
  "file.changed": defineWidget(FileChanged, asRecord),
  "git.commit": defineWidget(GitCommit, readCommit),
  "test.result": defineWidget(TestResult, asRecord),
  "image": defineWidget(ImageWidget, readImage),
  "change": defineWidget(ChangeNote, asRecord),
};

/** What the surface knows beyond an entry's data: the conversation's actions and the project's task titles. */
export interface PlanningWidgetContext {
  actions: PlanningAction[];
  tasks: { id: string; title: string }[];
}

function readPlanningAction(context: PlanningWidgetContext) {
  return (data: unknown, entry: ChatEntry): PlanningActionEntryData | null => {
    const record = asRecord(data);
    if (record?.kind === "proposal" && asRecord(record.action)) return { kind: "proposal", action: record.action as PlanningAction, tasks: context.tasks };
    if (record?.kind !== "outcome") return null;
    const event = { seq: entry.seq ?? 0, type: entry.eventType ?? "action.result", payload: asRecord(record.payload) ?? {}, createdAt: entry.createdAt } as PlanningEvent;
    const actions = asRecord(record.action) ? [record.action as PlanningAction] : context.actions;
    return { kind: "outcome", actionId: String(record.actionId ?? ""), title: planningHistoryEntry(event, actions, context.tasks)?.title ?? "" };
  };
}

function readRefinement(context: PlanningWidgetContext) {
  return (data: unknown): RefinementCardData | null => {
    const record = asRecord(data);
    if (!record || !asRecord(record.session)) return null;
    return { session: record.session as NoteRefinementSession, actions: Array.isArray(record.actions) ? record.actions : context.actions };
  };
}

/** The linked breakout, or the one its link event describes when the breakout list has not loaded it. */
function readBreakout(data: unknown, entry: ChatEntry): { breakout: PlanningBreakout } | null {
  const record = asRecord(data);
  if (!record) return null;
  if (asRecord(record.breakout)) return { breakout: record.breakout as PlanningBreakout };
  const p = asRecord(record.payload) ?? {};
  const returned = entry.eventType === "breakout.returned";
  return {
    breakout: {
      id: String(record.breakoutId ?? p.breakoutId ?? ""),
      projectId: String(p.projectId ?? ""),
      parentConversationId: String(p.parentConversationId ?? ""),
      parentConversationTitle: String(p.parentConversationTitle ?? ""),
      conversationId: String(p.conversationId ?? ""),
      title: String(p.title ?? "Breakout"),
      problem: String(p.problem ?? ""),
      status: returned ? "returned" : "open",
      summary: returned ? String(p.summary ?? "") : null,
      noteIds: Array.isArray(p.noteIds) ? p.noteIds : [],
      actionIds: Array.isArray(p.actionIds) ? p.actionIds : [],
      createdAt: entry.createdAt,
      updatedAt: entry.createdAt,
      returnedAt: returned ? entry.createdAt : null,
    },
  };
}

function readFocus(data: unknown): { focus: PlanningFocus } | null {
  const focus = asRecord(asRecord(data)?.focus);
  return focus && typeof focus.panel === "string" ? { focus: focus as PlanningFocus } : null;
}

/** The planning set with the surface's context; memoise it, rows re-render when the registry changes. */
export function planningWidgetsFor(context: PlanningWidgetContext): WidgetRegistry {
  return {
    "planning.action": defineWidget(PlanningActionEntry, readPlanningAction(context)),
    "planning.refinement": defineWidget(RefinementCard, readRefinement(context)),
    "planning.breakout": defineWidget(BreakoutCard, readBreakout),
    "planning.focus": defineWidget(PlanningFocusLink, readFocus),
  };
}

export const planningWidgets: WidgetRegistry = planningWidgetsFor({ actions: [], tasks: [] });

function readDesignBody(data: unknown): { body: string; stage: DesignStage | null } | null {
  const record = asRecord(data);
  return record && typeof record.body === "string" ? { body: record.body, stage: (record.stage as DesignStage | null) ?? null } : null;
}

function readDesignBrief(data: unknown): DesignBriefData | null {
  const body = readDesignBody(data);
  return body && { body: body.body, kind: "brief" };
}

function readDesignStage(data: unknown): DesignAgentMessageData | null {
  return readDesignBody(data);
}

function readDesignNote(kind: string) {
  return (data: unknown): DesignGateData | null => {
    const record = asRecord(data);
    return record && typeof record.body === "string" ? { kind: typeof record.kind === "string" ? record.kind : kind, body: record.body } : null;
  };
}

function readDesignOptions(data: unknown): DesignOptionsCardData | null {
  const record = asRecord(data);
  return record && Array.isArray(record.options) ? { ...record, options: record.options as DesignVisualOption[] } : null;
}

export const designWidgets: WidgetRegistry = {
  "design.brief": defineWidget(DesignBrief, readDesignBrief),
  "design.stage": defineWidget(DesignAgentMessage, readDesignStage),
  "design.question": defineWidget(DesignQuestion, readDesignStage),
  "design.gate": defineWidget(DesignGate, readDesignNote("gate")),
  "design.options": defineWidget(DesignOptionsCard, readDesignOptions),
  "error": defineWidget(DesignGate, readDesignNote("error")),
  "tool.call": engineeringWidgets["tool.call"],
  "run.progress": engineeringWidgets["run.progress"],
};

/** The one place each surface's widget set is registered. */
export const WIDGET_SETS: Record<ChatSurface, WidgetRegistry> = {
  workstream: engineeringWidgets,
  planning: planningWidgets,
  breakout: planningWidgets,
  design: designWidgets,
};
