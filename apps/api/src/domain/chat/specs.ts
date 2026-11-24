import { harnessFallbackOrder, type ChatSpec, type ChatSurface, type ProjectHarnessPolicy } from "@autopilot/contracts";
import type { HarnessAvailability, HarnessCandidate, HarnessSource } from "./harness-resolver";

/**
 * Local to apps/api until the chat contracts land in packages/contracts
 * (`HarnessPolicySpec` in chat.ts); the message templates stay here either way.
 */
export type HarnessSurface = "workstream" | "planning" | "design";

export interface HarnessMessages {
  overrideUnavailable(ctx: {
    adapter: string;
    policy: ProjectHarnessPolicy;
    availability: HarnessAvailability;
    candidates: HarnessCandidate[];
  }): string;
  surfaceUnavailable(adapter: string): string;
  noneAvailable(policy: ProjectHarnessPolicy): string;
  modelInvalid(ctx: { source: "request" | "saved"; error: string }): string;
  inheritanceDropped(ctx: { previous: string; adapter: string }): string;
  reason(ctx: {
    source: HarnessSource;
    adapter: string;
    candidate?: HarnessCandidate;
    policy: ProjectHarnessPolicy;
    context?: Record<string, string>;
  }): string;
  /** A queued or inherited turn's harness that the project no longer allows. */
  notAllowed(adapter: string): string;
  accountMissing(ctx: { adapter: string; explicit: boolean }): string;
  accountMismatch(ctx: { adapter: string; profileHarness: string; explicit: boolean }): string;
  openShellRefused: string;
}

export interface HarnessPolicySpec {
  surface: HarnessSurface;
  /** Preferred adapters, tried in order before the first remaining candidate; "scripted" stays last. */
  fallbackOrder: string[];
  allowOpenShell: boolean;
  allowPerTurnOverride: boolean;
  qualify?: "design-mode";
  inheritFromPreviousTurn: boolean;
  /** "scripted" may be requested, and is the last resort for an unrestricted project. */
  scriptedFallback: boolean;
  /** A harness pinned in the surface's own settings is a hard requirement. */
  surfacePin: boolean;
  /** Otherwise an unset model is left to the harness (null). */
  defaultModelWhenUnset: boolean;
  messages: HarnessMessages;
}

const workstreamMessages: HarnessMessages = {
  overrideUnavailable({ adapter, policy, availability }) {
    if (adapter !== "scripted" && policy.allowedHarnesses !== null && !policy.allowedHarnesses.includes(adapter)) {
      const allowed = policy.allowedHarnesses;
      return allowed.length
        ? `"${adapter}" is not assigned to this project (allowed: ${allowed.join(", ")})`
        : `"${adapter}" is not assigned to this project; choose a harness in its Harnesses tab`;
    }
    const seen = availability.reported.get(adapter);
    const available = Array.from(availability.ready.keys());
    const suffix = available.length ? ` (available: ${available.join(", ")})` : "";
    if (seen?.status === "broken") return `"${adapter}" is installed but unusable: ${seen.detail}`;
    if (seen?.status === "ready" && !seen.hasAdapter) {
      return `"${adapter}" is detected on a runtime, but no adapter drives it yet${suffix}`;
    }
    return `"${adapter}" is not installed on any online runtime${suffix}`;
  },
  surfaceUnavailable: (adapter) => `"${adapter}" is not installed on any online runtime`,
  noneAvailable: (policy) =>
    policy.allowedHarnesses?.length
      ? `None of this project's assigned harnesses (${policy.allowedHarnesses.join(", ")}) is available on an online runtime`
      : "This project has no harness assigned; choose one in its Harnesses tab before creating a task",
  inheritanceDropped: ({ previous, adapter }) =>
    `"${previous}" is no longer assigned to this project, so this follow-up runs on "${adapter}" instead.`,
  modelInvalid: ({ source, error }) =>
    `${source === "saved" ? "The model saved for this project" : "The requested model"} ` +
    `cannot be used: ${error}. Choose a supported model in the harness settings.`,
  reason({ source, candidate, policy }) {
    switch (source) {
      case "override":
        return `requested adapter, detected on ${candidate?.runtimeName}`;
      case "scripted-override":
        return "explicitly requested adapter";
      case "project-default":
        return `project default harness, detected on ${candidate?.runtimeName}`;
      case "scripted-fallback":
        return "no harness detected; using scripted adapter";
      case "inherited":
        return "follow-up message";
      default:
        return `auto-routed to ${policy.allowedHarnesses === null ? "detected" : "allowed"} harness on ${candidate?.runtimeName}`;
    }
  },
  notAllowed: (adapter) =>
    `"${adapter}" is no longer assigned to this project. Assign it in the project's Harnesses tab, or send a follow-up to run on an assigned harness.`,
  accountMissing: ({ adapter, explicit }) =>
    explicit
      ? "Unknown harness profile"
      : `The account this project assigns to "${adapter}" no longer exists. Choose another account in the project's Harnesses tab.`,
  accountMismatch: ({ adapter, profileHarness, explicit }) =>
    explicit
      ? `Profile belongs to "${profileHarness}" but this task routes to "${adapter}"`
      : `The account this project assigns to "${adapter}" belongs to "${profileHarness}". Update the project's Harnesses tab.`,
  openShellRefused: "",
};

const planningAccountError =
  "The project's PM harness account is missing or belongs to another harness. Update the project's Harnesses settings.";

const planningMessages: HarnessMessages = {
  overrideUnavailable: ({ adapter }) =>
    `The chosen PM harness (${adapter}) is not available on an online runtime or is not allowed by this project.`,
  surfaceUnavailable: (adapter) => `The configured PM harness (${adapter}) is not available on an online runtime.`,
  noneAvailable: () =>
    "No supported PM harness is available. Connect a runtime and allow a harness in the project's Harnesses settings.",
  modelInvalid: ({ source, error }) =>
    source === "request"
      ? `The chosen PM model cannot be used: ${error}`
      : `The model saved for this project's PM harness is no longer supported: ${error}. Update it in Project manager settings.`,
  reason: ({ source, adapter }) => `${source}: ${adapter}`,
  inheritanceDropped: ({ previous, adapter }) => `"${previous}" is no longer allowed; using "${adapter}".`,
  notAllowed: () => "The queued PM harness is no longer allowed by this project.",
  accountMissing: () => planningAccountError,
  accountMismatch: () => planningAccountError,
  openShellRefused:
    "PM conversations currently require a native harness account; the selected account requires OpenShell. Choose a native account in the project's Harnesses settings.",
};

const designAccountError = "The project's design harness account is missing or belongs to another harness.";

const designMessages: HarnessMessages = {
  overrideUnavailable({ adapter, candidates }) {
    const available = candidates.map((entry) => entry.adapter);
    return available.length
      ? `"${adapter}" is not a qualified design harness; choose one of: ${available.join(", ")}. A harness qualifies when an online, approved computer has it installed (Settings → Computers) and the project allows it.`
      : `"${adapter}" cannot be used: no harness is qualified for this review.`;
  },
  surfaceUnavailable: (adapter) => `"${adapter}" is not a qualified design harness.`,
  noneAvailable: () => "No harness is qualified for this design review.",
  modelInvalid: ({ source, error }) =>
    source === "saved" ? `The model saved for this project cannot be used for design: ${error}` : error,
  inheritanceDropped: ({ previous, adapter }) => `"${previous}" is no longer allowed; using "${adapter}".`,
  reason({ source, adapter, candidate, context }) {
    const name = candidate?.name ?? adapter;
    const mode = context?.modeLabel ?? "";
    if (source === "override") return `User override: ${name} chosen for ${context?.stageLabel ?? ""} (${mode}).`;
    if (source === "project-default") return `Project default harness ${name} is qualified for ${mode}.`;
    return `Auto-selected ${name}: first qualified harness for ${mode}.`;
  },
  notAllowed: () => "This design harness is no longer allowed by the project.",
  accountMissing: () => designAccountError,
  accountMismatch: () => designAccountError,
  openShellRefused: "Design stages require a native harness account. Choose a native account in project Harnesses settings.",
};

/**
 * One order for every chat surface, overridable in app settings
 * (`harnessFallbackOrder`): the ranked harnesses, then the rest of the catalog.
 * Read when it is needed, because the harnesses in effect can change.
 */
export function defaultHarnessFallbackOrder(): string[] {
  return harnessFallbackOrder();
}

export function withFallbackOrder(spec: HarnessPolicySpec, order: readonly string[]): HarnessPolicySpec {
  return { ...spec, fallbackOrder: [...order] };
}

export const HARNESS_SPECS: Record<HarnessSurface, HarnessPolicySpec> = {
  workstream: {
    surface: "workstream",
    get fallbackOrder() {
      return defaultHarnessFallbackOrder();
    },
    allowOpenShell: true,
    allowPerTurnOverride: true,
    inheritFromPreviousTurn: true,
    scriptedFallback: true,
    surfacePin: false,
    defaultModelWhenUnset: true,
    messages: workstreamMessages,
  },
  planning: {
    surface: "planning",
    get fallbackOrder() {
      return defaultHarnessFallbackOrder();
    },
    allowOpenShell: false,
    allowPerTurnOverride: true,
    inheritFromPreviousTurn: false,
    scriptedFallback: false,
    surfacePin: true,
    defaultModelWhenUnset: true,
    messages: planningMessages,
  },
  design: {
    surface: "design",
    get fallbackOrder() {
      return defaultHarnessFallbackOrder();
    },
    allowOpenShell: false,
    allowPerTurnOverride: true,
    qualify: "design-mode",
    inheritFromPreviousTurn: false,
    scriptedFallback: false,
    surfacePin: false,
    defaultModelWhenUnset: false,
    messages: designMessages,
  },
};

const placeholder = (idle: string, running: string, locked: string) => ({ idle, running, locked });

/** A message sent during a PM turn queues for the next turn; Cmd/Ctrl+Enter steers the running one. */
const planningComposer: ChatSpec["composer"] = {
  attachments: true,
  queueWhileRunning: true,
  interrupt: true,
  stop: true,
  harnessPicker: true,
  placeholder: placeholder(
    "Message the project manager",
    "Queued for when the PM finishes — Cmd/Ctrl+Enter steers it now",
    "This conversation records external proposals",
  ),
};

/** What each chat surface is: its harness policy, tools, prompt, widgets and composer. */
export const CHAT_SPECS: Record<ChatSurface, ChatSpec> = {
  supervisor: {
    surface: "supervisor",
    // The Head of Product runs on any harness and model the app allows; the user picks it in the composer.
    harness: { allowOpenShell: false, allowPerTurnOverride: true, inheritFromPreviousTurn: false },
    tools: [], prompt: ["role.supervisor"], widgets: ["pm.report"],
    composer: {
      attachments: false, queueWhileRunning: false, interrupt: false, stop: true, harnessPicker: true,
      placeholder: placeholder("Ask for a portfolio report, or choose a PM destination", "Routing…", "Portfolio unavailable"),
    },
    workspace: "scratch", session: "none", activity: "intent-only",
  },
  workstream: {
    surface: "workstream",
    harness: { allowOpenShell: true, allowPerTurnOverride: false, inheritFromPreviousTurn: true },
    tools: ["pr.open", "image.add"],
    prompt: ["rules.worktree", "design.handoff", "tool.pr", "tool.image"],
    widgets: ["approval", "run.status", "run.progress", "tool.call", "diff", "file.changed", "git.commit", "test.result", "image", "change", "error"],
    composer: {
      attachments: true,
      queueWhileRunning: true,
      interrupt: true,
      stop: true,
      harnessPicker: false,
      placeholder: placeholder("Message the agent", "Queued for when this turn ends — Cmd/Ctrl+Enter sends now", "This workstream is archived"),
    },
    workspace: "git-worktree",
    session: "harness-resume",
    activity: "full",
  },
  planning: {
    surface: "planning",
    harness: { allowOpenShell: false, allowPerTurnOverride: true, inheritFromPreviousTurn: false },
    tools: ["planning.context", "planning.focus", "planning.action", "planning.plan", "planning.refine", "planning.note", "planning.config", "planning.memory"],
    prompt: ["role.pm", "tool.planning.pm"],
    widgets: ["planning.action", "planning.refinement", "planning.breakout", "planning.focus", "config.request", "pm.report", "approval", "run.progress", "tool.call", "error"],
    composer: planningComposer,
    workspace: "scratch",
    session: "harness-resume",
    activity: "intent-only",
  },
  breakout: {
    surface: "breakout",
    harness: { allowOpenShell: false, allowPerTurnOverride: true, inheritFromPreviousTurn: false },
    tools: ["planning.context", "planning.focus", "planning.action", "planning.refine", "planning.note", "planning.memory"],
    prompt: ["role.breakout", "tool.planning.breakout"],
    widgets: ["planning.action", "planning.breakout", "planning.focus", "approval", "run.progress", "tool.call", "error"],
    composer: {
      ...planningComposer,
      placeholder: placeholder(
        "Message the breakout",
        "Queued for when the breakout finishes — Cmd/Ctrl+Enter steers it now",
        "This breakout has returned",
      ),
    },
    workspace: "scratch",
    session: "harness-resume",
    activity: "intent-only",
  },
  canvas: {
    surface: "canvas",
    harness: { allowOpenShell: false, allowPerTurnOverride: true, inheritFromPreviousTurn: false },
    // Its tools are the canvas role's grants (the canvas plugin's), not core verbs.
    tools: [],
    prompt: ["role.canvas"],
    widgets: ["approval", "run.progress", "tool.call", "image", "error"],
    composer: {
      ...planningComposer,
      placeholder: placeholder(
        "Ask the design agent",
        "Queued for when the design agent finishes — Cmd/Ctrl+Enter steers it now",
        "The design agent is unavailable",
      ),
    },
    workspace: "scratch",
    session: "harness-resume",
    activity: "intent-only",
  },
  design: {
    surface: "design",
    harness: { allowOpenShell: false, allowPerTurnOverride: true, qualify: "design-mode", inheritFromPreviousTurn: false },
    tools: [],
    prompt: ["role.design"],
    widgets: ["design.brief", "design.stage", "design.question", "design.gate", "design.options", "approval", "run.progress", "error"],
    composer: {
      attachments: true,
      queueWhileRunning: false,
      interrupt: false,
      stop: true,
      harnessPicker: true,
      placeholder: placeholder("Reply to the design agent", "The design agent is working…", "This design is handed off"),
    },
    workspace: "scratch",
    session: "none",
    output: { kind: "json-file", file: "design-artifact.json", maxBytes: 3 * 1024 * 1024 },
    activity: "progress-only",
  },
};
