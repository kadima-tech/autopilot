import { harnessShortName, type SupervisorOverview, type VoiceRoute, type VoiceScreen, type VoiceTarget, type VoiceView } from "@autopilot/contracts";
import type { Db } from "../db";
import { isCredentialRejection } from "./accounts";
import type { JevVoiceOption } from "./jev-routing";
import { spokenTicket, type VoicePendingItem } from "./voice-pending";

type Row = Record<string, any>;

/*
 * The fast path of a voice message: what can be answered without the harness
 * agent. Tier 0 is this file's word lists and command table; tier 1 is one Jev
 * decision among the options built here. Nothing here writes: `VoiceService`
 * carries out the action that was chosen and records the turn.
 */

const words = (text: string) => text.toLowerCase().replace(/['’]/g, "").split(/[^a-z0-9]+/).filter(Boolean);
const compact = (text: string) => text.toLowerCase().replace(/[^a-z0-9]/g, "");

/**
 * How well a spoken reference names an item, 0 to 1. A tracker identifier
 * said in any form ("COR-4262", "cor 4262") is an exact match; otherwise the
 * share of the reference's words found in the title.
 */
export function voiceMatchScore(query: string, item: { identifier?: string | null; title: string }): number {
  const identifier = compact(item.identifier ?? "");
  if (identifier && compact(query).includes(identifier)) return 1;
  const wanted = words(query);
  const title = words(item.title);
  if (!wanted.length || !title.length) return 0;
  const hits = wanted.filter((word) => title.some((candidate) => candidate === word || (word.length > 3 && candidate.startsWith(word)))).length;
  const share = hits / wanted.length;
  return compact(item.title).includes(compact(query)) ? Math.max(share, 0.9) : share * 0.8;
}

const SMALL_WORDS = new Set(["the", "and", "for", "from", "with", "that", "this", "into", "a", "an", "of", "to", "in", "on", "as", "is", "it"]);

/** How much of an item's title a whole utterance mentions, 0 to 0.9: the reverse of `voiceMatchScore`, for text that is more than a reference. */
function mentionScore(utterance: string[], title: string): number {
  const named = words(title).filter((word) => !SMALL_WORDS.has(word));
  if (!named.length) return 0;
  const hits = named.filter((word) => utterance.some((said) => said === word || (said.length > 3 && word.startsWith(said)))).length;
  return (hits / named.length) * 0.9;
}

/** The identifier said as whole words: "cor 4262" names COR-4262 and never COR-42. */
function namesIdentifier(said: string[], identifier: string | null): boolean {
  const wanted = compact(identifier ?? "");
  if (!wanted) return false;
  for (let from = 0; from < said.length; from += 1) {
    let joined = "";
    for (let to = from; to < said.length && joined.length < wanted.length; to += 1) {
      joined += said[to];
      if (joined === wanted) return true;
    }
  }
  return false;
}

const FILLER = new Set(["please", "okay", "ok", "um", "uh", "well", "hey", "autopilot", "thanks"]);

/** What was said, lower-cased, without punctuation or filler ("Okay, yes please." is "yes"). */
export function voiceUtterance(text: string): string {
  return words(text.replace(/thank you/gi, " ")).filter((word) => !FILLER.has(word)).join(" ");
}

/** The only things that answer a pending confirmation, as the whole utterance. */
export const VOICE_YES = ["yes", "yeah", "yep", "do it", "go ahead", "confirm", "approve", "sure"] as const;
export const VOICE_NO = ["no", "nope", "dont", "do not", "cancel that", "stop", "never mind", "nevermind"] as const;

/** "yes" or "no" when the whole utterance is one of the listed answers; anything longer is a command, not an answer. */
export function voiceConfirmationReply(text: string): "yes" | "no" | null {
  const said = voiceUtterance(text);
  if ((VOICE_YES as readonly string[]).includes(said)) return "yes";
  if ((VOICE_NO as readonly string[]).includes(said)) return "no";
  return null;
}

/** Words that only acknowledge what was said. Alone or strung together they are not a command. */
export const VOICE_ACKNOWLEDGEMENTS = [
  "yeah", "yep", "yup", "yes", "gotcha", "got it", "cool", "right", "alright", "all right", "sure", "fine", "good", "great", "nice", "perfect",
  "understood", "i see", "makes sense", "sounds good", "no problem", "mhm", "mm", "hmm", "never mind", "nevermind",
] as const;

const LONGEST_FIRST = [...VOICE_ACKNOWLEDGEMENTS].sort((a, b) => b.length - a.length);

/** Whether the whole utterance is acknowledgement or filler ("Yeah, gotcha.", "Okay, thanks"), with nothing asked. */
export function isVoiceAcknowledgement(text: string): boolean {
  let rest = voiceUtterance(text);
  while (rest) {
    const said = LONGEST_FIRST.find((phrase) => rest === phrase || rest.startsWith(`${phrase} `));
    if (!said) return false;
    rest = rest.slice(said.length).trimStart();
  }
  return true;
}

/** A project, ticket or workstream the user may be talking about. */
export interface VoiceItem {
  kind: "project" | "task" | "workstream";
  id: string;
  projectId: string;
  projectName: string;
  title: string;
  identifier: string | null;
  status: string;
  /** A workstream with a run that can be stopped. */
  running: boolean;
}

export interface VoiceCandidate {
  item: VoiceItem;
  score: number;
}

/** What a fast tier does. A changing tool is always called without a confirmation key, so it only asks. */
export type VoiceAction =
  | { do: "show"; target: VoiceTarget; reason: string }
  | { do: "pending" }
  | { do: "status"; item: VoiceItem }
  | { do: "instruct_pm"; projectId: string }
  | { do: "tool"; tool: "start_work" | "stop_work" | "decide"; input: Record<string, unknown> };

/** What a message is answered from. The lists are read once, and only when a tier needs them. */
export interface VoiceScene {
  text: string;
  view?: VoiceView;
  projects: VoicePortfolio["projects"];
  overview(): Promise<SupervisorOverview>;
  items(): Promise<VoiceItem[]>;
  pending(): Promise<VoicePendingItem[]>;
  screens(): Promise<VoiceScreen[]>;
}

/** The projects a message can name, and the overview of their state. Reading the overview takes seconds on a large install, so only an answer that reports on it asks. */
export interface VoicePortfolio {
  projects: { id: string; name: string }[];
  overview(): Promise<SupervisorOverview>;
}

export const once = <T>(load: () => Promise<T>) => {
  let loaded: Promise<T> | undefined;
  return () => (loaded ??= load());
};

export const voicePortfolio = (overview: SupervisorOverview): VoicePortfolio =>
  ({ projects: overview.projects.map((project) => ({ id: project.id, name: project.name })), overview: async () => overview });

export function voiceScene(
  db: Db, text: string, view: VoiceView | undefined, portfolio: VoicePortfolio,
  load: { pending: () => Promise<VoicePendingItem[]>; screens: () => Promise<VoiceScreen[]> },
): VoiceScene {
  const { projects } = portfolio;
  return { text, view, projects, overview: once(portfolio.overview), pending: once(load.pending), screens: once(load.screens), items: once(() => loadVoiceItems(db, projects)) };
}

const ITEM_LIMIT = 5000;

async function loadVoiceItems(db: Db, projects: VoiceScene["projects"]): Promise<VoiceItem[]> {
  const name = new Map(projects.map((project) => [project.id, project.name]));
  const tasks = await db.rows<Row>(
    `select id,project_id,title,external_identifier,status from project_tasks where ignored_at is null order by created_at desc limit $1`, [ITEM_LIMIT]);
  const workstreams = await db.rows<Row>(
    `select w.id,w.project_id,w.title,w.status,
        exists(select 1 from runs r where r.workstream_id=w.id and r.status in ('queued','leased','running','recovering','pending_approval')) as running
       from workstreams w where not w.archived order by w.updated_at desc limit $1`, [ITEM_LIMIT]);
  const item = (kind: VoiceItem["kind"], row: Row): VoiceItem => ({
    kind, id: String(row.id), projectId: String(row.project_id), projectName: name.get(String(row.project_id)) ?? "",
    title: String(row.title ?? ""), identifier: row.external_identifier ? String(row.external_identifier) : null,
    status: String(row.status ?? ""), running: row.running === true,
  });
  return [
    ...projects.map((project): VoiceItem => ({ kind: "project", id: project.id, projectId: project.id, projectName: project.name, title: project.name, identifier: null, status: "", running: false })),
    ...tasks.map((row) => item("task", row)),
    ...workstreams.map((row) => item("workstream", row)),
  ].filter((entry) => name.has(entry.projectId));
}

const CANDIDATE_LIMIT = 8;

/** The items an utterance most plausibly names, best first. */
export function voiceCandidates(text: string, items: VoiceItem[]): VoiceCandidate[] {
  const said = words(text);
  return items
    .map((item) => ({ item, score: Math.max(voiceMatchScore(text, item), mentionScore(said, item.title)) }))
    .filter((candidate) => candidate.score > 0.2)
    .sort((a, b) => b.score - a.score || a.item.title.length - b.item.title.length)
    .slice(0, CANDIDATE_LIMIT);
}

export function voiceItemTarget(item: VoiceItem): VoiceTarget {
  return item.kind === "project" ? { kind: "project", projectId: item.id }
    : item.kind === "task" ? { kind: "task", projectId: item.projectId, taskId: item.id }
    : { kind: "workstream", projectId: item.projectId, workstreamId: item.id };
}

function itemName(item: VoiceItem): string {
  return item.kind === "project" ? `the project ${item.title}`
    : item.kind === "task" ? `the ticket ${spokenTicket({ external_identifier: item.identifier, title: item.title })} in ${item.projectName}`
    : `workstream "${item.title}" in ${item.projectName}`;
}

/** The project a bare "the board" means: the one on screen, else the only one. */
function currentProject(scene: VoiceScene): string | null {
  const shown = scene.view?.projectId;
  if (shown && scene.projects.some((project) => project.id === shown)) return shown;
  return scene.projects.length === 1 ? scene.projects[0]!.id : null;
}

function projectNamed(scene: VoiceScene, name: string): string | null {
  const wanted = compact(name);
  const named = scene.projects.filter((project) => compact(project.name) === wanted);
  return wanted && named.length === 1 ? named[0]!.id : null;
}

// Longer verbs first: a pattern that captures the rest must not read "open up planning" as open "up planning".
const GO = "(?:(?:can|could) you )?(?:open up|open|show me|show|go to|navigate to|take me to|jump to|bring up|pull up|switch to|display)";
const show = (target: VoiceTarget, reason: string): VoiceAction => ({ do: "show", target, reason });

/** What people call a view when its title is not the word they use, by the view's layout id. */
export const VOICE_VIEW_SYNONYMS: Record<string, readonly string[]> = {
  engineering: ["work", "workstreams"],
  planning: ["plan", "pm", "project manager"],
  design: ["designs"],
  projects: ["project list", "portfolio"],
};

const VIEW_NOUN = "(?: (?:page|panel|view|tab|screen|section|window))?";
/** A title as it may be said: "Agents & tools" is "agents and tools", or without the "and". */
const phrases = (label: string) => [words(label.replace(/&/g, " and ")).join(" "), words(label).join(" ")];
const screenNames = (screen: VoiceScreen) => [...new Set([...phrases(screen.title), ...phrases(screen.id), ...(VOICE_VIEW_SYNONYMS[screen.id] ?? [])])];

export interface VoiceScreenRef {
  screen: VoiceScreen;
  tab?: VoiceScreen["tabs"][number];
}

/**
 * The view or tab `said` names: a view by its title or synonym, a tab by its
 * title ("the breakouts"), or both ("planning board", "the board in planning").
 * A tab title several views share means the one on screen (`current`). Null
 * unless exactly one fits.
 */
export function voiceScreenNamed(screens: readonly VoiceScreen[], said: string, current?: string): VoiceScreenRef | null {
  const only = <T>(found: T[]) => (found.length === 1 ? found[0]! : null);
  const viewsNamed = (name: string) => screens.filter((screen) => screenNames(screen).includes(name));
  const tabsNamed = (name: string, within: readonly VoiceScreen[]) =>
    within.flatMap((screen) => screen.tabs.filter((tab) => [...phrases(tab.title), ...phrases(tab.id)].includes(name)).map((tab) => ({ screen, tab })));

  const views = viewsNamed(said);
  if (views.length) return views.length === 1 ? { screen: views[0]! } : null;
  const tabs = tabsNamed(said, screens);
  if (tabs.length) return tabs.find((found) => found.screen.id === current) ?? only(tabs);

  const within = /^(.+?)(?: tab)? (?:in|on|of|for|under) (?:the )?(.+)$/.exec(said);
  const scoped: VoiceScreenRef[] = within ? viewsNamed(within[2]!.replace(new RegExp(`${VIEW_NOUN}$`), "")).flatMap((screen) => tabsNamed(within[1]!, [screen])) : [];
  for (const screen of screens) {
    for (const name of screenNames(screen)) {
      if (said.startsWith(`${name} `)) scoped.push(...tabsNamed(said.slice(name.length + 1), [screen]));
    }
  }
  // Two names of one view ("plan board", "planning board") reach the same tab.
  return only(scoped.filter((found, index) => scoped.findIndex((other) => other.screen === found.screen && other.tab === found.tab) === index));
}

/** Where a view or tab is shown. Settings lives in its own window, which the older target kinds already open. */
export function voiceScreenTarget({ screen, tab }: VoiceScreenRef): VoiceTarget {
  if (screen.placement === "preferences") return tab ? { kind: "settings-section", section: tab.id } : { kind: "settings" };
  return { kind: "view", screen: screen.id, ...(tab ? { tab: tab.id } : {}) };
}

export function spokenScreen(screens: readonly VoiceScreen[], target: VoiceTarget): string {
  const screen = screens.find((candidate) => candidate.id === target.screen);
  const tab = screen?.tabs.find((candidate) => candidate.id === target.tab);
  return tab ? `Opening ${tab.title} in ${screen!.title}.` : `Opening ${screen?.title ?? "that view"}.`;
}
const inProject = (projectId: string | null, kind: "board" | "notes" | "project", reason: string): VoiceAction | null =>
  projectId ? show({ kind, projectId }, reason) : null;

interface VoiceCommand {
  /** Recorded as the turn's `intent`. */
  intent: string;
  /** Tried against `voiceUtterance(text)`; the first that matches and resolves wins. */
  patterns: RegExp[];
  /** Null when what was said does not name exactly one thing: the next tier decides. */
  resolve(scene: VoiceScene, said: string): VoiceAction | null | Promise<VoiceAction | null>;
}

/** Tier 0: the commands answered without a model. Deliberately few and exact; everything else goes on to tier 1. */
export const VOICE_COMMANDS: readonly VoiceCommand[] = [
  {
    intent: "answer:pending",
    patterns: [new RegExp(`^(?:${GO} )?(?:what needs (?:me|my attention)|what(?:s| is) waiting(?: (?:for|on) me)?|what do i need to do)$`)],
    resolve: () => ({ do: "pending" }),
  },
  {
    intent: "show:board",
    patterns: [new RegExp(`^${GO} (?:the |my )?board$`)],
    resolve: (scene) => inProject(currentProject(scene), "board", "The board you asked for"),
  },
  {
    intent: "show:board",
    patterns: [new RegExp(`^${GO} (?:the )?board (?:of|for|in) (?:the )?(.+?)(?: project)?$`), new RegExp(`^${GO} (?:the )?(.+) board$`)],
    resolve: (scene, said) => inProject(projectNamed(scene, said), "board", "The board you asked for"),
  },
  {
    intent: "show:settings-section",
    patterns: [new RegExp(`^${GO} (?:the )?voice settings$`)],
    resolve: () => show({ kind: "settings-section", section: "voice" }, "The voice settings"),
  },
  {
    intent: "show:settings",
    patterns: [new RegExp(`^${GO} (?:the )?(?:settings|preferences)$`)],
    resolve: () => show({ kind: "settings" }, "The settings"),
  },
  {
    intent: "show:head-of-product",
    patterns: [new RegExp(`^${GO} (?:the )?head of product$`)],
    resolve: () => show({ kind: "head-of-product" }, "The Head of Product"),
  },
  {
    intent: "show:notes",
    patterns: [new RegExp(`^${GO} (?:the |my )?notes$`)],
    resolve: (scene) => inProject(currentProject(scene), "notes", "The notes you asked for"),
  },
  {
    intent: "show:project",
    patterns: [new RegExp(`^${GO} (?:the )?project (.+)$`), new RegExp(`^${GO} (?:the )?(.+) project$`)],
    resolve: (scene, said) => inProject(projectNamed(scene, said), "project", "The project you asked for"),
  },
  {
    intent: "show:view",
    patterns: [new RegExp(`^${GO} (?:the |my )?(.+?)${VIEW_NOUN}$`)],
    resolve: async (scene, said) => {
      const named = voiceScreenNamed(await scene.screens(), said, scene.view?.screen);
      return named ? show(voiceScreenTarget(named), named.tab ? `The ${named.tab.title} tab` : `The ${named.screen.title} view`) : null;
    },
  },
  {
    intent: "answer:status",
    patterns: [new RegExp(`^(?:${GO}|(?:what(?:s| is) )?(?:the )?status of|how is) (?:the )?(?:ticket |task |issue |workstream )?(.+)$`)],
    resolve: async (scene, said) => {
      const named = words(said);
      const exact = (await scene.items()).filter((item) => voiceMatchScore(said, item) === 1 && namesIdentifier(named, item.identifier));
      return exact.length === 1 ? { do: "status", item: exact[0]! } : null;
    },
  },
];

/** Tier 0's command table applied to one message. */
export async function matchVoiceCommand(scene: VoiceScene): Promise<{ intent: string; action: VoiceAction } | null> {
  const said = voiceUtterance(scene.text);
  for (const command of VOICE_COMMANDS) {
    for (const pattern of command.patterns) {
      const match = pattern.exec(said);
      if (!match) continue;
      const action = await command.resolve(scene, match[1] ?? "");
      if (action) return { intent: command.intent, action };
    }
  }
  return null;
}

const PENDING_LIMIT = 8;
const PROJECT_LIMIT = 6;

const targetKey = (target: VoiceTarget) =>
  [target.kind, target.projectId, target.taskId, target.workstreamId, target.conversationId, target.actionId, target.approvalId, target.section, target.screen, target.tab]
    .filter(Boolean).join(":");

/** One sentence without its closing full stop, so it reads inside another. */
const bare = (sentence: string) => sentence.replace(/[.\s]+$/, "");

/**
 * Tier 1: every action Jev may choose for this message, most relevant first,
 * with what each key does. A key carries its ids; `actions` is the only way a
 * chosen key is turned into an action, so Jev cannot name something that was
 * not offered.
 */
export function voiceOptions(scene: VoiceScene, items: VoiceItem[], pending: VoicePendingItem[], overview: SupervisorOverview, screens: readonly VoiceScreen[] = []): {
  options: JevVoiceOption[];
  actions: Map<string, VoiceAction>;
  state: Record<string, unknown>;
  candidates: VoiceCandidate[];
} {
  const options: JevVoiceOption[] = [];
  const actions = new Map<string, VoiceAction>();
  const offer = (key: string, description: string, action: VoiceAction) => {
    if (actions.has(key)) return;
    actions.set(key, action);
    options.push({ key, description });
  };
  const offerShow = (target: VoiceTarget, description: string, reason: string) => offer(`show:${targetKey(target)}`, description, show(target, reason));
  const offerItem = (item: VoiceItem) => {
    const name = itemName(item);
    offerShow(voiceItemTarget(item), `Open ${name}.`, "What you asked about");
    offer(`answer:status:${item.kind}:${item.id}`, `Say the status of ${name}.`, { do: "status", item });
    if (item.kind === "task") offer(`tool:start_work:${item.id}`, `Start work on ${name}.`, { do: "tool", tool: "start_work", input: { projectId: item.projectId, taskId: item.id } });
    if (item.kind === "workstream" && item.running) offer(`tool:stop_work:${item.id}`, `Stop the running work on ${name}.`, { do: "tool", tool: "stop_work", input: { workstreamId: item.id } });
  };
  const offerPm = (project: { id: string; name: string }) => offer(`tool:instruct_pm:${project.id}`,
    `Send what the user said to the project manager of ${project.name}, as an instruction to plan, prioritise, create or change tickets.`,
    { do: "instruct_pm", projectId: project.id });

  const offerTabs = (screen: VoiceScreen, where: string) => {
    for (const tab of screen.tabs) {
      offerShow({ kind: "view", screen: screen.id, tab: tab.id }, `Open the ${tab.title} tab of the ${screen.title} view${where}.`, `The ${tab.title} tab`);
    }
  };

  const candidates = voiceCandidates(scene.text, items);
  const current = scene.projects.find((project) => project.id === currentProject(scene));
  const views = screens.filter((screen) => screen.placement === "main");
  const shown = views.find((screen) => screen.id === scene.view?.screen);

  // First, so the cut to Jev's option limit never drops a view.
  for (const screen of views) {
    const also = VOICE_VIEW_SYNONYMS[screen.id]?.length ? ` (also called ${VOICE_VIEW_SYNONYMS[screen.id]!.join(", ")})` : "";
    const about = bare(screen.description);
    offerShow({ kind: "view", screen: screen.id },
      `Open the ${screen.title} view${also}${about ? `: ${about.charAt(0).toLowerCase()}${about.slice(1)}` : ""}.`, `The ${screen.title} view`);
  }
  const viewed = items.find((item) =>
    (item.kind === "workstream" && item.id === scene.view?.workstreamId) || (item.kind === "task" && item.id === scene.view?.taskId));

  offer("answer:pending", "Say what is waiting on the user: approvals, proposed decisions, requested settings and blocked or failed work.", { do: "pending" });
  offerShow({ kind: "needs-you" }, "Open the list of everything that needs the user.", "What needs you");
  if (viewed) offerItem(viewed);
  if (current) {
    offerShow({ kind: "board", projectId: current.id }, `Open the board of ${current.name}, the project on screen.`, "The board you asked for");
    offerShow({ kind: "notes", projectId: current.id }, `Open the notes of ${current.name}.`, "The notes you asked for");
    offerPm(current);
  }
  if (shown) offerTabs(shown, ", which is on screen");
  for (const candidate of candidates) offerItem(candidate.item);
  for (const item of pending.slice(0, PENDING_LIMIT)) {
    const about = bare(item.description);
    offerShow(item.target, `Open this waiting item: ${about}.`, "Waiting on you");
    if (item.target.kind !== "approval" && item.target.kind !== "decision") continue;
    for (const decision of ["approve", "reject"] as const) {
      offer(`tool:decide:${decision}:${targetKey(item.target)}`, `${decision === "approve" ? "Approve" : "Reject"} this: ${about}.`,
        { do: "tool", tool: "decide", input: { target: item.target, decision } });
    }
  }
  const named = candidates.filter((candidate) => candidate.item.kind === "project").map((candidate) => candidate.item.id);
  const plausible = [...scene.projects.filter((project) => named.includes(project.id)), ...scene.projects.filter((project) => !named.includes(project.id))].slice(0, PROJECT_LIMIT);
  for (const project of plausible) {
    offerPm(project);
    offerShow({ kind: "project", projectId: project.id }, `Open the project ${project.name}.`, "The project you asked for");
    offerShow({ kind: "board", projectId: project.id }, `Open the board of ${project.name}.`, "The board you asked for");
  }
  offerShow({ kind: "settings" }, "Open the app's settings.", "The settings");
  offerShow({ kind: "settings-section", section: "voice" }, "Open the voice settings.", "The voice settings");
  offerShow({ kind: "head-of-product" }, "Open the Head of Product, who reports across every project.", "The Head of Product");
  for (const screen of views) if (screen !== shown) offerTabs(screen, "");

  const state = {
    screen: scene.view
      ? { name: scene.view.screen, tab: scene.view.tab ?? null, project: current?.name ?? null, showing: viewed ? itemName(viewed) : null }
      : null,
    projects: overview.projects.slice(0, 20).map((project) => ({ name: project.name, stage: project.stage, conditions: project.conditions, activeWork: project.activeWork })),
    waiting: pending.slice(0, PENDING_LIMIT).map((item) => item.description),
    matches: candidates.map(({ item, score }) => ({ kind: item.kind, name: itemName(item), status: item.status, score: Number(score.toFixed(2)) })),
  };
  return { options, actions, state, candidates };
}

/** The candidates as the agent is told about them when a fast tier hands the message on. */
export function voiceHint(candidates: VoiceCandidate[]) {
  return candidates.map(({ item, score }) => ({
    kind: item.kind, title: item.title, identifier: item.identifier, projectName: item.projectName, status: item.status,
    score: Number(score.toFixed(2)), target: voiceItemTarget(item),
  }));
}

const SPOKEN_PENDING = 3;

/** What is waiting, as it is said: how many, then the newest few. */
export function spokenPending(items: VoicePendingItem[]): string {
  if (!items.length) return "Nothing is waiting on you.";
  const count = items.length === 1 ? "One thing is" : `${items.length} things are`;
  const rest = items.length - SPOKEN_PENDING;
  return [`${count} waiting on you.`, ...items.slice(0, SPOKEN_PENDING).map((item) => item.description), ...(rest > 0 ? [`And ${rest} more.`] : [])].join(" ");
}

/** Why a tier 2 turn reached the agent, from what the fast tiers recorded on it (`escalated`, `jev`). */
export function voiceRoute(data: Record<string, any> | null | undefined): VoiceRoute {
  switch (data?.escalated) {
    case "system_notice":
    case "no_key":
      return { reason: data.escalated };
    case "jev_failed":
      return { reason: `jev_failed:${String(data.jev?.code ?? "unknown")}` };
    case "escalate":
      return { reason: "jev_escalated" };
    case "low_confidence":
      return { reason: "low_confidence", confidence: data.jev?.confidence ?? null, ...(typeof data.jev?.threshold === "number" ? { threshold: data.jev.threshold } : {}) };
    default:
      return { reason: "no_fast_match" };
  }
}

/** What a failed agent turn says when the user can act on the cause; null leaves it to the app's own line. */
export function spokenTurnFailure(adapter: string, error: string | null | undefined): string | null {
  return isCredentialRejection(error) ? `I could not reach the agent: the ${harnessShortName(adapter)} sign-in was refused. Rotate it in Settings.` : null;
}

/** What is said when the app is pointed at `target`, from the sentence that names it. */
export function spokenShow(target: VoiceTarget, description: string): string {
  if (target.kind === "approval" || target.kind === "decision") return description;
  if (target.kind === "needs-you") return "Showing what needs you.";
  return `Showing ${description.charAt(0).toLowerCase()}${description.slice(1)}`;
}

export function spokenProjectStatus(project: SupervisorOverview["projects"][number]): string {
  const work = project.activeWork === 0 ? "Nothing is running" : project.activeWork === 1 ? "1 workstream is active" : `${project.activeWork} workstreams are active`;
  return `${project.name}: ${project.conditions.join(", ").replaceAll("_", " ")}. ${work}.`;
}
