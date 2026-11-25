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
  /** The proposal (frame) the user chose; approval continues in the design gate. */
  chosen: string | null;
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
  conversationId: string | null;
}

export interface Round {
  room: CanvasRoom;
  number: number;
  proposals: CanvasFrame[];
}

/** The rounds of an isolated canvas in the order they were added, each with its proposals in order. */
export function roundsOf(doc: Pick<CanvasDoc, "rooms" | "frames">): Round[] {
  return doc.rooms
    .filter((room) => room.role === "proposal")
    .map((room, index) => ({ room, number: index + 1, proposals: doc.frames.filter((frame) => frame.room === room.id) }));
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
    pickedAt: typeof raw.pickedAt === "string" ? raw.pickedAt : "",
  };
}
