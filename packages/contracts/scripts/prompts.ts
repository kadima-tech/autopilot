/*
 * The prompt fixture: what a lease's `chat` block and its composed prompt are
 * for a spread of runs. `crates/contracts` must produce the same bytes.
 */

import type { ChatSurface, DesignHandoffReference, LeaseToolGrant } from "../src/index";
import { composePrompt, leaseChat } from "../src/index";

interface PromptCase {
  name: string;
  surface: ChatSurface;
  conflictFix?: boolean;
  tools?: { openChangeUrl?: string | null; imageUrl?: string | null; planningUrl?: string | null; memoryUrl?: string | null } | null;
  toolGrants?: LeaseToolGrant[];
  instructions?: string[];
  voice?: boolean;
  task?: { title?: string; objective?: string; design?: DesignHandoffReference };
  workspace?: { worktree: string; branch: string; baseBranch?: string; workstreamBranch?: string };
}

const design: DesignHandoffReference = {
  reviewId: "drev_1",
  versionId: "dver_3",
  version: 3,
  title: "Checkout redesign",
  mode: "html-prototype",
  format: "html",
  path: "/work/.autopilot/design/spec.html",
};
const workspace = { worktree: "/work/tree", branch: "ap/run-1", baseBranch: "main", workstreamBranch: "ap/ws-1" };
const allTools = { openChangeUrl: "http://cp/pr", imageUrl: "http://cp/img", planningUrl: "http://cp/plan", memoryUrl: "http://cp/mem" };
const task = { title: "Add retries", objective: "Retry transient failures." };

const CASES: PromptCase[] = [
  { name: "workstream-bare", surface: "workstream", task, workspace },
  { name: "workstream-all-tools", surface: "workstream", task, workspace, tools: allTools },
  { name: "workstream-image-only", surface: "workstream", task, workspace, tools: { openChangeUrl: null, imageUrl: "http://cp/img" } },
  { name: "workstream-conflict-fix", surface: "workstream", conflictFix: true, task, workspace, tools: allTools },
  { name: "workstream-design", surface: "workstream", task: { ...task, design }, workspace, tools: allTools },
  {
    name: "workstream-design-mock",
    surface: "workstream",
    task: {
      ...task,
      design: {
        ...design,
        mode: "annotated-spec",
        format: "markdown",
        path: "/work/.autopilot/design/spec.md",
        mock: { path: "/work/.autopilot/design/spec-mock.html" },
      },
    },
    workspace,
    tools: allTools,
  },
  { name: "workstream-minimal", surface: "workstream", task: { title: "Only a title", objective: "" }, workspace: { worktree: "/w", branch: "b" } },
  { name: "workstream-no-workspace", surface: "workstream", task },
  {
    name: "workstream-grants",
    surface: "workstream",
    task,
    workspace,
    tools: allTools,
    toolGrants: [{ id: "image.add", url: "http://cp/img", version: 2 }, { id: "memory.propose", url: "http://cp/mem" }],
  },
  {
    name: "workstream-plugins",
    surface: "workstream",
    task,
    workspace,
    toolGrants: [
      { id: "pr.open", url: "http://cp/pr" },
      { id: "weather.lookup", url: "http://cp/tool/weather", version: 3, usage: "Look up the weather for a city: {\"city\":\"<name>\"}" },
    ],
    instructions: ["Follow the house style guide.", "Prefer small commits."],
  },
  { name: "planning-plugins", surface: "planning", task: { title: "PM", objective: "Plan" }, toolGrants: [], instructions: ["Ask about budgets."] },
  { name: "planning", surface: "planning", task: { title: "PM", objective: "Plan" }, tools: allTools },
  { name: "planning-no-grants", surface: "planning", task: { title: "PM", objective: "Plan" }, toolGrants: [] },
  { name: "breakout", surface: "breakout", task: { title: "Breakout", objective: "Focus" }, tools: allTools },
  { name: "design", surface: "design", task: { title: "Design", objective: "Draw" } },
  { name: "canvas", surface: "canvas", task: { title: "Canvas", objective: "Sketch" } },
  { name: "supervisor", surface: "supervisor", task: { title: "Portfolio", objective: "Report" } },
  {
    name: "voice",
    surface: "supervisor",
    voice: true,
    task: { title: "Voice", objective: "Answer" },
    toolGrants: [{ id: "voice.status", url: "http://cp/voice/status", usage: "Read the portfolio: {}" }],
  },
];

export function renderPrompts(): string {
  const out = CASES.map((run) => {
    const chat = leaseChat(run.surface, { conflictFix: run.conflictFix, tools: run.tools, toolGrants: run.toolGrants, instructions: run.instructions, voice: run.voice });
    // How the worker composes a run's prompt from its lease (composeRunPrompt).
    const granted = (id: string) => chat.toolGrants.find((grant) => grant.id === id)?.url ?? null;
    const prompt = composePrompt(chat.promptParts, {
      task: run.task as { title: string; objective: string; design?: DesignHandoffReference },
      tools: { openChangeUrl: granted("pr.open"), imageUrl: granted("image.add"), memoryUrl: granted("memory.propose") },
      pluginInstructions: chat.instructions,
      pluginTools: chat.toolGrants.flatMap((grant) => (grant.usage ? [{ id: grant.id, usage: grant.usage }] : [])),
      workspace: run.workspace ?? ({} as never),
    });
    return { ...run, chat, prompt };
  });
  return `${JSON.stringify(out, null, 1)}\n`;
}
