import { CanvasError, type CanvasDoc, type CanvasFrame, type CanvasOp, type CanvasRoom } from "./canvas";

/*
 * Design tickets on the canvas. A design ticket is picked up from the
 * Canvas view, usually for one view of the app room, and gets an isolated
 * canvas of its own that its design sub-agent fills with proposals:
 *
 * - Each feedback round is a proposal room ("Round 1", "Round 2"…); the view
 *   shows rounds as columns, newest at the right.
 * - Each proposal is a frame in its round, stacked top to bottom in order.
 * - The isolated canvas never holds the app room and nothing on it merges
 *   into one: the application canvas changes only once a proposal is
 *   approved through the ticket's design gate.
 */

/** Separates the project from the design ticket in an isolated canvas's storage key. */
export const TICKET_SEPARATOR = ":";

/** The storage key of a design ticket's isolated canvas. */
export function ticketCanvasKey(projectId: string, ticketId: string): string {
  return `${projectId}${TICKET_SEPARATOR}${ticketId}`;
}

/** The project a canvas key belongs to: the key itself, or the part before a ticket's separator. */
export function canvasProject(key: string): string {
  return key.split(TICKET_SEPARATOR)[0] ?? key;
}

/** What is kept beside a ticket's isolated canvas. */
export interface TicketLink {
  /** The app-room frame (view) the ticket was picked up for, if any. */
  view: string | null;
  /** The proposal (frame) the user chose, not yet approved. */
  chosen: string | null;
  /** The proposal approved and handed to engineering; the choice is closed after it. */
  approved: string | null;
  pickedAt: string;
}

/** A ticket as the Canvas view lists it. */
export interface CanvasTicket {
  id: string;
  title: string;
  status: string;
  /** The feature ticket the design serves, by title. */
  feature: string;
  /** The view on the app canvas this ticket is about, when one is known. */
  view: string | null;
  viewName: string;
  /** Picked up from the canvas (it has an isolated canvas link). */
  picked: boolean;
  rounds: number;
  proposals: number;
  chosen: string | null;
  /** The proposal approved and pinned for engineering, once it is. */
  approved: string | null;
  conversationId: string | null;
}

export interface Round {
  room: CanvasRoom;
  number: number;
  /** Every frame of the round. */
  frames: CanvasFrame[];
  /** The round's proposals: whole units, each one or more frames. */
  proposals: Proposal[];
}

/** A proposal: one direction that may span several screens and flow states. Choosing it chooses all of them. */
export interface Proposal {
  /** What a choice names: the frames' shared `proposal` id, or the frame's own id for a single-frame proposal. */
  key: string;
  frames: CanvasFrame[];
}

export function proposalKey(frame: CanvasFrame): string {
  return frame.proposal || frame.id;
}

/** Group a round's frames into proposals, in the order their first frame appears; a multi-screen proposal is never split. */
export function proposalsOf(frames: CanvasFrame[]): Proposal[] {
  const units: Proposal[] = [];
  for (const frame of frames) {
    const key = proposalKey(frame);
    const unit = units.find((entry) => entry.key === key);
    if (unit) unit.frames.push(frame);
    else units.push({ key, frames: [frame] });
  }
  return units;
}

/** The rounds of an isolated canvas in the order they were added, each with its proposals in order. */
export function roundsOf(doc: Pick<CanvasDoc, "rooms" | "frames">): Round[] {
  return doc.rooms
    .filter((room) => room.role === "proposal")
    .map((room, index) => {
      const frames = doc.frames.filter((frame) => frame.room === room.id);
      return { room, number: index + 1, frames, proposals: proposalsOf(frames) };
    });
}

/** Refuse what an isolated canvas never holds: the app room, or a merge into one. */
export function refuseOnIsolated(ops: CanvasOp[]): void {
  for (const op of ops) {
    if (op.op === "room.add" && op.role === "app") throw new CanvasError("A design ticket's isolated canvas has no app room: add proposals in round rooms.");
    if (op.op === "room.merge") throw new CanvasError("A proposal reaches the application canvas only once it is approved through the ticket's design gate.");
  }
}

function normal(value: string): string {
  return value.toLowerCase().replace(/[^a-z0-9]+/g, " ").trim();
}

/**
 * The app screens a ticket affects, its sub-agent's grounding: the view it
 * was picked up for while that frame is still in the app room, then every
 * app frame whose name its design context names (route, screens,
 * components) or its title contains.
 */
export function ticketViews(appFrames: CanvasFrame[], link: TicketLink | null, hints: string[]): CanvasFrame[] {
  const said = hints.map(normal).filter(Boolean);
  const named = appFrames.filter((frame) => {
    const name = normal(frame.name);
    return name && said.some((hint) => hint === name || ` ${hint} `.includes(` ${name} `));
  });
  const linked = link?.view ? appFrames.find((frame) => frame.id === link.view) : undefined;
  return linked ? [linked, ...named.filter((frame) => frame !== linked)] : named;
}

/** The app view a ticket is about: the first of the screens it affects. */
export function ticketView(appFrames: CanvasFrame[], link: TicketLink | null, hints: string[]): CanvasFrame | null {
  return ticketViews(appFrames, link, hints)[0] ?? null;
}

/** The frames of a canvas's app rooms: the product as it is. */
export function appFrames(doc: Pick<CanvasDoc, "rooms" | "frames">): CanvasFrame[] {
  const app = new Set(doc.rooms.filter((room) => room.role === "app").map((room) => room.id));
  return doc.frames.filter((frame) => app.has(frame.room));
}

/**
 * What a ticket's design context names, for finding the screens it affects:
 * its route, screens and components, its title and its feature's title.
 */
export function ticketHints(context: unknown, title: string, feature: string | null): string[] {
  const raw = (typeof context === "string" ? JSON.parse(context || "{}") : context ?? {}) as Record<string, unknown>;
  const list = (value: unknown) => (Array.isArray(value) ? value.map(String) : []);
  return [String(raw.route ?? ""), ...list(raw.screens), ...list(raw.components), title, feature ?? ""].filter(Boolean);
}

/** Read a stored link leniently. */
export function readLink(value: unknown): TicketLink | null {
  if (!value || typeof value !== "object") return null;
  const raw = value as Partial<TicketLink>;
  return {
    view: typeof raw.view === "string" && raw.view ? raw.view : null,
    chosen: typeof raw.chosen === "string" && raw.chosen ? raw.chosen : null,
    approved: typeof raw.approved === "string" && raw.approved ? raw.approved : null,
    pickedAt: typeof raw.pickedAt === "string" ? raw.pickedAt : "",
  };
}

/** Refused once a ticket's proposal is approved: its canvas is closed to choices and resets. */
export const APPROVED_CLOSED = "A proposal on this ticket is already approved and handed to engineering.";

/**
 * Why an approved proposal would have nowhere to go in `workflow`, or null
 * when it reaches engineering. `reaches` says whether `design.approved` from
 * a node gets to an engineering node (`approvedDesignReachesEngineering`).
 * The sentence says what to change, so the user can fix it and approve again.
 */
export function handoffBlocked(
  nodes: readonly { id: string; plugin: string; title: string }[],
  plugin: string,
  reaches: (nodeId: string) => boolean,
): string | null {
  const canvas = nodes.filter((node) => node.plugin === plugin);
  if (canvas.length === 0) {
    return "This project's workflow has no Canvas node, so an approved proposal has nowhere to go. Add the Canvas node in Workflow, connect its Approved designs output to Engineering, then approve again.";
  }
  if (canvas.some((node) => reaches(node.id))) return null;
  return `The ${canvas[0]!.title} node in this project's workflow is not connected to Engineering, so an approved proposal has nowhere to go. In Workflow, connect ${canvas[0]!.title}'s Approved designs (design.approved) to Engineering, then approve again.`;
}

const SPEC_IMAGE_MAX = 1_500_000;

/**
 * The spec an approved proposal becomes: the proposal as the design ticket's
 * pinned artifact, which engineering builds from. An HTML proposal is its
 * page; any other is written out, with its elements when it has them.
 */
export function proposalSpec(proposal: CanvasFrame | CanvasFrame[], ticketTitle: string, label: string) {
  const frames = Array.isArray(proposal) ? proposal : [proposal];
  const first = frames[0]!;
  const title = `${ticketTitle} · ${label} ${first.name}`.slice(0, 500);
  const said = (frame: CanvasFrame) =>
    [
      ["Heading", frame.heading],
      ["Detail", frame.detail],
      ["Primary action", frame.action],
      ["Note", frame.note],
    ].filter(([, text]) => text?.trim()) as [string, string][];
  const meta = { source: "canvas", frame: first.id, frames: frames.map((frame) => frame.id), proposal: label };
  if (frames.length === 1 && first.kind === "html" && first.html.trim()) {
    return {
      kind: "spec" as const,
      format: "html" as const,
      title,
      body: first.html,
      annotations: said(first).map(([target, note], index) => ({ id: `a${index + 1}`, target, note })),
      meta,
    };
  }
  const lines: string[] = [];
  if (frames.length === 1) lines.push(`# ${first.name}`, "", `Approved proposal ${label} from the design ticket's canvas.`, "");
  else lines.push(`# ${first.name}`, "", `Approved proposal ${label} from the design ticket's canvas: ${frames.length} screens that belong together.`, "");
  for (const frame of frames) {
    if (frames.length > 1) lines.push(`## Screen: ${frame.name}`, "");
    for (const [target, note] of said(frame)) lines.push(`- **${target}:** ${note}`);
    if (frame.next && frames.some((other) => other.id === frame.next)) lines.push(`- **Leads to:** ${frames.find((other) => other.id === frame.next)!.name}`);
    if (frame.kind === "html" && frame.html.trim() && frames.length > 1) lines.push("", "```html", frame.html, "```");
    if (frame.kind === "image" && frame.image && frame.image.length <= SPEC_IMAGE_MAX) lines.push("", `![${frame.name}](${frame.image})`);
    if (frame.design) lines.push("", frames.length > 1 ? "### Screen elements" : "## Screen elements", "", "```json", JSON.stringify(frame.design, null, 2), "```");
    lines.push("");
  }
  return { kind: "spec" as const, format: "markdown" as const, title, body: lines.join("\n").trim(), meta };
}
