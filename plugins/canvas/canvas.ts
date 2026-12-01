import { z } from "zod";
import { addNode, DesignError, DesignNode, designRoot, moveNode, NodeChanges, removeNode, updateNode } from "./design";

/*
 * The design canvas: one document per project that the user and the agent
 * edit with the same operations.
 *
 * - Rooms group frames. The `app` room is the application as it is: the
 *   discovery pass builds it from the current product and accepted designs
 *   are added to it, so the canvas always holds the whole app. `proposal`
 *   rooms are design-shotgun directions for one feature: the agent proposes
 *   several, the user makes one current, combines frames from several into a
 *   new one, and adds the chosen one to the app.
 * - Frames are screens on the canvas: a heading, a detail line and one
 *   action whose link (`next`) is the flow to the next frame. A design frame
 *   carries the screen as an element tree (`design.ts`) the user and the
 *   agent edit element by element; a frame may instead carry a full HTML
 *   page or an image.
 * - Every change is an operation batch (`CanvasOp[]`). The user's batches
 *   apply at once. The agent's apply at once only when they stay inside its
 *   own uncommitted proposals; anything touching the app or the user's
 *   rooms waits as a pending change the user applies or dismisses.
 */

/**
 * A frame's footprint on the canvas, as the Canvas view draws it: always
 * this wide, with a name tag above the screen, and at least this tall; a
 * design taller than its width stretches the frame (`frameSize`).
 */
export const FRAME_WIDTH = 240;
export const FRAME_HEIGHT = 206;
export const FRAME_TAG = 26;
/** The space left beside a frame that had to be moved off another. */
export const FRAME_GAP = 40;
/** Horizontal step between frames placed in a row. */
export const FRAME_STEP_X = FRAME_WIDTH + FRAME_GAP;
/** Vertical step between rows of frames: room under each for the label the view draws there. */
export const FRAME_STEP_Y = 263;
/** Where the first room starts, and the gap left above a new room. */
export const CANVAS_ORIGIN = { x: 60, y: 120 };
export const ROOM_GAP = 140;
/** Frames placed in one row before wrapping. */
export const ROW_LENGTH = 4;

export const MAX_TITLE = 80;
export const MAX_TEXT = 400;
export const MAX_NOTE = 400;
export const MAX_HTML = 200_000;
export const MAX_IMAGE = 2_000_000;
export const MAX_OPS = 200;
/** Versions kept per project. */
export const HISTORY_LIMIT = 80;

export const FrameKind = z.enum(["screen", "design", "html", "image"]);
export type FrameKind = z.infer<typeof FrameKind>;
export const FrameStyle = z.enum(["project", "local"]);
export const RoomRole = z.enum(["app", "proposal"]);
export const Author = z.enum(["user", "agent"]);
export type Author = z.infer<typeof Author>;

const id = z.string().trim().min(1).max(64).regex(/^[A-Za-z0-9_.:-]+$/, "Use letters, digits, '.', '_', ':' or '-'");
const title = z.string().trim().max(MAX_TITLE);
const text = z.string().max(MAX_TEXT);
const coord = z.number().finite().min(-100_000).max(100_000);

export interface CanvasFrame {
  id: string;
  room: string;
  /** The screen's name, shown on the frame's tag. */
  name: string;
  heading: string;
  detail: string;
  /** The frame's primary action label; its link is `next`. */
  action: string;
  next: string | null;
  x: number;
  y: number;
  note: string;
  /**
   * The proposal this frame belongs to, on a ticket's isolated canvas: frames
   * of one round that share it are one proposal (screens and flow states of a
   * single direction). Empty (or absent on older frames) means the frame is a
   * proposal by itself.
   */
  proposal?: string;
  style: z.infer<typeof FrameStyle>;
  kind: FrameKind;
  /** A full HTML page, for `kind: "html"`. */
  html: string;
  /** An image URL or data URI, for `kind: "image"`. */
  image: string;
  /** The screen as elements, for `kind: "design"`. */
  design: DesignNode | null;
  author: Author;
}

export interface CanvasRoom {
  id: string;
  title: string;
  /** What the direction is about, in a sentence or two. */
  brief: string;
  role: z.infer<typeof RoomRole>;
  /** The feature a proposal is a direction for; directions for one feature are alternatives. */
  feature: string;
  /**
   * The app room a proposal is a direction for. Empty (and absent in older
   * documents) means the project's first app, so a single-app project never
   * names one.
   */
  app?: string;
  /** For an app room: the project application (project-wide id) it shows. Empty: the project's first. */
  application?: string;
  /** The direction made current among its feature's alternatives. */
  current: boolean;
  /** The direction has been added to the app room. */
  merged: boolean;
  author: Author;
}

export interface PendingChange {
  id: string;
  summary: string;
  ops: CanvasOp[];
  /** The revision the change was made against; applying it on a later one needs a refresh first. */
  baseRevision: number;
  createdAt: string;
  /** Who made it: the agent, or the user's draft of direct edits. Older changes are the agent's. */
  author?: Author;
}

export interface CanvasDoc {
  projectId: string;
  revision: number;
  rooms: CanvasRoom[];
  frames: CanvasFrame[];
  pending: PendingChange | null;
  updatedAt: string;
}

export interface CanvasVersion {
  revision: number;
  title: string;
  author: Author;
  at: string;
  rooms: CanvasRoom[];
  frames: CanvasFrame[];
}

const frameFields = {
  name: title.optional(),
  heading: title.optional(),
  detail: text.optional(),
  action: title.optional(),
  next: id.nullable().optional(),
  x: coord.optional(),
  y: coord.optional(),
  note: z.string().max(MAX_NOTE).optional(),
  proposal: id.nullable().optional(),
  style: FrameStyle.optional(),
  kind: FrameKind.optional(),
  html: z.string().max(MAX_HTML).optional(),
  image: z.string().max(MAX_IMAGE).optional(),
  design: DesignNode.nullable().optional(),
};

export const CanvasOp = z.discriminatedUnion("op", [
  z.object({
    op: z.literal("room.add"),
    id: id.optional(),
    title: title.min(1),
    brief: text.optional(),
    role: RoomRole.optional(),
    feature: title.optional(),
    /** For a proposal: the id of the app room it is for; omit for the first app. */
    app: id.optional(),
    /** For an app room: the project application it shows. */
    application: id.optional(),
  }),
  z.object({ op: z.literal("room.update"), room: id, title: title.min(1).optional(), brief: text.optional(), feature: title.optional(), app: id.optional() }),
  z.object({ op: z.literal("room.remove"), room: id }),
  /** Make a direction current among its feature's alternatives. */
  z.object({ op: z.literal("room.current"), room: id }),
  /** Add a direction's frames to the app room, below what is there. */
  z.object({ op: z.literal("room.merge"), room: id }),
  /** Copy frames from any rooms into a new proposal, keeping the links between the copied frames. */
  z.object({
    op: z.literal("rooms.combine"),
    id: id.optional(),
    title: title.min(1),
    brief: text.optional(),
    feature: title.optional(),
    app: id.optional(),
    frames: z.array(id).min(1).max(100),
  }),
  z.object({ op: z.literal("frame.add"), id: id.optional(), room: id, ...frameFields }),
  z.object({ op: z.literal("frame.update"), frame: id, room: id.optional(), ...frameFields }),
  z.object({ op: z.literal("frame.remove"), frame: id }),
  /** Add an element (with its children) into a box of a design frame, at `index` or last. */
  z.object({ op: z.literal("node.add"), frame: id, parent: id, index: z.number().int().min(0).optional(), node: DesignNode }),
  /** Change an element's properties; `null` clears one. */
  z.object({ op: z.literal("node.update"), frame: id, node: id, set: NodeChanges }),
  z.object({ op: z.literal("node.move"), frame: id, node: id, parent: id, index: z.number().int().min(0).optional() }),
  z.object({ op: z.literal("node.remove"), frame: id, node: id }),
]);
export type CanvasOp = z.infer<typeof CanvasOp>;

export const CanvasOps = z.array(CanvasOp).min(1).max(MAX_OPS);

export class CanvasError extends Error {}

/** A frame's design, or the sentence saying it has none. */
function designOf(frame: CanvasFrame): DesignNode {
  if (!frame.design) throw new CanvasError(`"${frame.name}" is not a design frame.`);
  return frame.design;
}

/** Run a design change, worded as the canvas's own refusal when it fails. */
function designed(work: () => DesignNode): DesignNode {
  try {
    return work();
  } catch (err) {
    if (err instanceof DesignError) throw new CanvasError(err.message);
    throw err;
  }
}

export function emptyCanvas(projectId: string, now = new Date().toISOString()): CanvasDoc {
  return { projectId, revision: 0, rooms: [], frames: [], pending: null, updatedAt: now };
}

/** Read a stored document leniently: what is malformed is dropped, never fatal. */
export function readCanvas(projectId: string, value: unknown): CanvasDoc {
  const doc = emptyCanvas(projectId);
  if (!value || typeof value !== "object") return doc;
  const raw = value as Partial<CanvasDoc>;
  return {
    ...doc,
    revision: Number.isInteger(raw.revision) ? Number(raw.revision) : 0,
    rooms: Array.isArray(raw.rooms) ? raw.rooms : [],
    frames: Array.isArray(raw.frames) ? raw.frames : [],
    pending: raw.pending && typeof raw.pending === "object" ? raw.pending : null,
    updatedAt: typeof raw.updatedAt === "string" ? raw.updatedAt : doc.updatedAt,
  };
}

/**
 * A frame's size on the canvas, as the Canvas view draws it: [`FRAME_WIDTH`]
 * wide, and as tall as its design's page scaled to that width (with its tag),
 * never shorter than [`FRAME_HEIGHT`].
 */
export function frameSize(frame: Pick<CanvasFrame, "kind" | "design">): { width: number; height: number } {
  const page = frame.kind === "design" ? frame.design : null;
  const tall = page && typeof page.width === "number" && page.width > 0 && typeof page.height === "number"
    ? FRAME_TAG + (page.height * FRAME_WIDTH) / page.width
    : 0;
  return { width: FRAME_WIDTH, height: Math.max(FRAME_HEIGHT, tall) };
}

/** How far frames may overlap and still count as side by side (a hand-made layout is rarely exact). */
const OVERLAP_SLACK = 12;

/** Whether two frames would be drawn over each other. */
function covers(a: CanvasFrame, b: CanvasFrame): boolean {
  const sa = frameSize(a);
  const sb = frameSize(b);
  return a.x + OVERLAP_SLACK < b.x + sb.width && b.x + OVERLAP_SLACK < a.x + sa.width
    && a.y + OVERLAP_SLACK < b.y + sb.height && b.y + OVERLAP_SLACK < a.y + sa.height;
}

/**
 * Keep `frame` where it was put unless that covers another frame; then move
 * it right, past what it lands on, until it is clear. A row stays a row, and
 * nothing is ever placed on top of something else.
 */
export function clearSpot(frames: CanvasFrame[], frame: CanvasFrame): void {
  for (;;) {
    const crowded = frames.filter((other) => other !== frame && covers(frame, other));
    if (!crowded.length) return;
    frame.x = Math.max(...crowded.map((other) => other.x + frameSize(other).width + FRAME_GAP));
  }
}

/** The lowest edge of what is on the canvas, so a new room starts below it. */
function bottom(frames: CanvasFrame[]): number {
  if (!frames.length) return CANVAS_ORIGIN.y - ROOM_GAP;
  return Math.max(...frames.map((frame) => frame.y + frameSize(frame).height));
}

/** Where the next frame of `room` goes when the operation gives no position. */
export function nextSlot(frames: CanvasFrame[], room: string): { x: number; y: number } {
  const members = frames.filter((frame) => frame.room === room);
  if (!members.length) return { x: CANVAS_ORIGIN.x, y: bottom(frames) + ROOM_GAP };
  const top = Math.min(...members.map((frame) => frame.y));
  const left = Math.min(...members.map((frame) => frame.x));
  const index = members.length;
  return { x: left + (index % ROW_LENGTH) * FRAME_STEP_X, y: top + Math.floor(index / ROW_LENGTH) * FRAME_STEP_Y };
}

/** The app room a room belongs to: an app room is its own; a proposal's is the one it names, else the first. */
export function appRoomOf(rooms: CanvasRoom[], room: CanvasRoom): CanvasRoom | undefined {
  if (room.role === "app") return room;
  const apps = rooms.filter((candidate) => candidate.role === "app");
  return apps.find((candidate) => candidate.id === room.app) ?? apps[0];
}

/** Feature directions are lettered A, B, C… in the order they were added. */
export function roomStamp(rooms: CanvasRoom[], room: CanvasRoom): string {
  if (room.role === "app") return "App";
  const siblings = rooms.filter((other) => other.role === "proposal" && other.feature === room.feature);
  const index = siblings.findIndex((other) => other.id === room.id);
  return index < 26 ? String.fromCharCode(65 + Math.max(0, index)) : String(index + 1);
}

function slug(value: string): string {
  return value.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 24) || "item";
}

function freshId(taken: Set<string>, prefix: string, hint: string): string {
  const base = `${prefix}_${slug(hint)}`;
  let candidate = base;
  for (let n = 2; taken.has(candidate); n++) candidate = `${base}_${n}`;
  taken.add(candidate);
  return candidate;
}

/**
 * Apply one batch to a document and return the new one. The batch is all or
 * nothing: an operation naming a room or frame that does not exist refuses
 * the whole batch with a sentence saying which.
 */
export function applyOps(doc: CanvasDoc, ops: CanvasOp[], author: Author): CanvasDoc {
  const rooms = doc.rooms.map((room) => ({ ...room }));
  const frames = doc.frames.map((frame) => ({ ...frame }));
  const taken = new Set([...rooms.map((room) => room.id), ...frames.map((frame) => frame.id)]);
  /** Frames this batch adds or changes, checked against the app room's rule after it. */
  const touched = new Set<CanvasFrame>();
  /** Frames placed for someone (the agent's, or any given no position), cleared of the others after the batch. */
  const placed = new Set<CanvasFrame>();
  const appNamed = (key: string) => {
    const found = rooms.find((candidate) => candidate.id === key && candidate.role === "app");
    if (!found) throw new CanvasError(`"${key}" is not an app room on the canvas.`);
    return found;
  };
  const room = (key: string) => {
    const found = rooms.find((candidate) => candidate.id === key);
    if (!found) throw new CanvasError(`There is no room "${key}" on the canvas.`);
    return found;
  };
  const frame = (key: string) => {
    const found = frames.find((candidate) => candidate.id === key);
    if (!found) throw new CanvasError(`There is no frame "${key}" on the canvas.`);
    return found;
  };
  const claim = (wanted: string | undefined, prefix: string, hint: string) => {
    if (!wanted) return freshId(taken, prefix, hint);
    if (taken.has(wanted)) throw new CanvasError(`"${wanted}" is already used on the canvas.`);
    taken.add(wanted);
    return wanted;
  };
  /** The app room a proposal is for; the first app when it names none, created when there is none. */
  const appRoom = (forRoom?: CanvasRoom) => {
    const existing = forRoom ? appRoomOf(rooms, forRoom) : rooms.find((candidate) => candidate.role === "app");
    if (existing) return existing;
    const created: CanvasRoom = {
      id: claim(undefined, "room", "app"), title: "Application", brief: "", role: "app", feature: "", current: true, merged: false, author,
    };
    rooms.unshift(created);
    return created;
  };
  const copyFrames = (sources: CanvasFrame[], target: string, origin: { x: number; y: number }) => {
    const left = Math.min(...sources.map((source) => source.x));
    const top = Math.min(...sources.map((source) => source.y));
    const ids = new Map(sources.map((source) => [source.id, claim(undefined, "frame", source.name || source.heading)]));
    for (const source of sources) {
      frames.push({
        ...source,
        id: ids.get(source.id)!,
        room: target,
        next: source.next && ids.has(source.next) ? ids.get(source.next)! : null,
        x: origin.x + (source.x - left),
        y: origin.y + (source.y - top),
        author,
      });
    }
  };

  for (const op of ops) {
    switch (op.op) {
      case "room.add": {
        const role = op.role ?? "proposal";
        if (role === "app" && op.app) throw new CanvasError("An app room does not belong to another app.");
        if (op.app) appNamed(op.app);
        const feature = role === "app" ? "" : op.feature?.trim() || op.title;
        const first = role === "proposal" && !rooms.some((candidate) => candidate.role === "proposal" && candidate.feature === feature);
        rooms.push({
          id: claim(op.id, "room", op.title),
          title: op.title,
          brief: op.brief ?? "",
          role,
          feature,
          ...(op.app ? { app: op.app } : {}),
          ...(op.application && role === "app" ? { application: op.application } : {}),
          current: role === "app" || first,
          merged: false,
          author,
        });
        break;
      }
      case "room.update": {
        const target = room(op.room);
        if (op.title !== undefined) target.title = op.title;
        if (op.brief !== undefined) target.brief = op.brief;
        if (op.feature !== undefined && target.role === "proposal") target.feature = op.feature.trim() || target.title;
        if (op.app !== undefined) {
          if (target.role !== "proposal") throw new CanvasError("Only a proposal belongs to an app.");
          target.app = appNamed(op.app).id;
        }
        break;
      }
      case "room.remove": {
        const target = room(op.room);
        const removed = new Set(frames.filter((candidate) => candidate.room === target.id).map((candidate) => candidate.id));
        rooms.splice(rooms.indexOf(target), 1);
        for (let i = frames.length - 1; i >= 0; i--) if (removed.has(frames[i]!.id)) frames.splice(i, 1);
        for (const candidate of frames) if (candidate.next && removed.has(candidate.next)) candidate.next = null;
        if (target.current && target.role === "proposal") {
          const sibling = rooms.find((candidate) => candidate.role === "proposal" && candidate.feature === target.feature);
          if (sibling) sibling.current = true;
        }
        break;
      }
      case "room.current": {
        const target = room(op.room);
        if (target.role !== "proposal") throw new CanvasError("Only a proposal can be made current.");
        for (const candidate of rooms) if (candidate.role === "proposal" && candidate.feature === target.feature) candidate.current = candidate === target;
        break;
      }
      case "room.merge": {
        const target = room(op.room);
        if (target.role !== "proposal") throw new CanvasError("Only a proposal can be added to the app.");
        const sources = frames.filter((candidate) => candidate.room === target.id);
        if (!sources.length) throw new CanvasError(`"${target.title}" has no frames to add.`);
        const app = appRoom(target);
        const appFrames = frames.filter((candidate) => candidate.room === app.id);
        const origin = appFrames.length
          ? { x: Math.min(...appFrames.map((candidate) => candidate.x)), y: Math.max(...appFrames.map((candidate) => candidate.y)) + FRAME_STEP_Y }
          : { x: CANVAS_ORIGIN.x, y: bottom(frames) + ROOM_GAP };
        // Make room: everything below the app room moves down by the height added.
        const height = Math.max(...sources.map((s) => s.y)) - Math.min(...sources.map((s) => s.y)) + FRAME_STEP_Y;
        for (const candidate of frames) if (candidate.room !== app.id && candidate.y >= origin.y - FRAME_HEIGHT / 2) candidate.y += height;
        copyFrames(sources, app.id, origin);
        target.merged = true;
        for (const candidate of rooms) if (candidate.role === "proposal" && candidate.feature === target.feature) candidate.current = candidate === target;
        break;
      }
      case "rooms.combine": {
        const sources = op.frames.map(frame);
        const feature = op.feature?.trim() || rooms.find((candidate) => candidate.id === sources[0]!.room && candidate.role === "proposal")?.feature || op.title;
        const created: CanvasRoom = {
          id: claim(op.id, "room", op.title), title: op.title, brief: op.brief ?? "", role: "proposal", feature, current: false, merged: false, author,
        };
        const sourceRoom = rooms.find((candidate) => candidate.id === sources[0]!.room);
        const appId = op.app ? appNamed(op.app).id : sourceRoom?.role === "app" ? sourceRoom.id : sourceRoom?.app;
        if (appId) created.app = appId;
        rooms.push(created);
        copyFrames(sources, created.id, { x: CANVAS_ORIGIN.x, y: bottom(frames) + ROOM_GAP });
        break;
      }
      case "frame.add": {
        const target = room(op.room);
        const slot = nextSlot(frames, target.id);
        const name = op.name?.trim() || op.heading?.trim() || "Screen";
        const kind = op.kind ?? (op.design ? "design" : op.html ? "html" : op.image ? "image" : "screen");
        frames.push({
          id: claim(op.id, "frame", name),
          room: target.id,
          name,
          heading: op.heading ?? name,
          detail: op.detail ?? "",
          action: op.action ?? "",
          next: null,
          x: op.x ?? slot.x,
          y: op.y ?? slot.y,
          note: op.note ?? "",
          proposal: op.proposal ?? "",
          style: op.style ?? "project",
          kind,
          html: op.html ?? "",
          image: op.image ?? "",
          design: op.design ? designed(() => designRoot(op.design!)) : null,
          author,
        });
        touched.add(frames[frames.length - 1]!);
        if (author === "agent" || op.x === undefined || op.y === undefined) placed.add(frames[frames.length - 1]!);
        // Links are resolved after the batch, so frames may link forward.
        if (op.next !== undefined) frames[frames.length - 1]!.next = op.next;
        break;
      }
      case "frame.update": {
        const target = frame(op.frame);
        if (op.room !== undefined) target.room = room(op.room).id;
        for (const key of ["name", "heading", "detail", "action", "note", "style", "kind", "html", "image"] as const) {
          if (op[key] !== undefined) (target as unknown as Record<string, unknown>)[key] = op[key];
        }
        if (op.proposal !== undefined) target.proposal = op.proposal ?? "";
        if (op.design !== undefined) target.design = op.design && designed(() => designRoot(op.design!));
        if (op.x !== undefined) target.x = Math.round(op.x);
        if (op.y !== undefined) target.y = Math.round(op.y);
        if (op.next !== undefined) target.next = op.next;
        if (op.kind !== undefined || op.html !== undefined || op.image !== undefined || op.room !== undefined) touched.add(target);
        if (author === "agent" && (op.x !== undefined || op.y !== undefined)) placed.add(target);
        break;
      }
      case "frame.remove": {
        const target = frame(op.frame);
        frames.splice(frames.indexOf(target), 1);
        for (const candidate of frames) if (candidate.next === target.id) candidate.next = null;
        break;
      }
      case "node.add": {
        const target = frame(op.frame);
        target.design = designed(() => addNode(designOf(target), op.parent, op.node, op.index));
        break;
      }
      case "node.update": {
        const target = frame(op.frame);
        target.design = designed(() => updateNode(designOf(target), op.node, op.set));
        break;
      }
      case "node.move": {
        const target = frame(op.frame);
        target.design = designed(() => moveNode(designOf(target), op.node, op.parent, op.index));
        break;
      }
      case "node.remove": {
        const target = frame(op.frame);
        target.design = designed(() => removeNode(designOf(target), op.node));
        break;
      }
    }
  }
  // The agent places frames where it likes, and the user drops them where
  // they like; only a frame placed for someone moves, and only off another.
  const unsettled = new Set([...placed].filter((candidate) => frames.includes(candidate)));
  for (const candidate of unsettled) {
    unsettled.delete(candidate);
    clearSpot(frames.filter((other) => !unsettled.has(other)), candidate);
  }
  if (author === "agent") {
    const appRooms = new Set(rooms.filter((candidate) => candidate.role === "app").map((candidate) => candidate.id));
    for (const candidate of touched) {
      if (appRooms.has(candidate.room) && (candidate.kind === "image" || candidate.kind === "html")) {
        throw new CanvasError(`The app room shows each screen rebuilt from canvas elements: build "${candidate.name}" as a design frame (kind "design"), not a screenshot or an HTML page.`);
      }
    }
  }
  for (const candidate of frames) {
    if (candidate.next === candidate.id) throw new CanvasError(`"${candidate.name}" cannot link to itself.`);
    if (candidate.next && !frames.some((other) => other.id === candidate.next)) {
      throw new CanvasError(`"${candidate.name}" links to "${candidate.next}", which is not on the canvas.`);
    }
  }
  return { ...doc, rooms, frames };
}

/**
 * Whether an agent's batch only touches its own uncommitted proposals (new
 * rooms, or proposals it wrote that are not current and not in the app).
 * Those are alternatives by nature and apply at once; anything else waits
 * for the user as a pending change.
 */
export function agentAppliesDirectly(doc: CanvasDoc, ops: CanvasOp[]): boolean {
  const own = new Set(doc.rooms.filter((room) => room.role === "proposal" && room.author === "agent" && !room.current && !room.merged).map((room) => room.id));
  const ownFrames = new Set(doc.frames.filter((frame) => own.has(frame.room)).map((frame) => frame.id));
  // Frames added to its own rooms in this batch may be linked before they are added.
  for (const op of ops) {
    if ((op.op === "room.add" || op.op === "rooms.combine") && op.id) own.add(op.id);
    if (op.op === "frame.add" && op.id && own.has(op.room)) ownFrames.add(op.id);
  }
  for (const op of ops) {
    switch (op.op) {
      case "room.add":
        if (op.role === "app") return false;
        if (op.id) own.add(op.id);
        else return false; // a frame cannot be placed in it without its id; keep it reviewable
        break;
      case "rooms.combine":
        if (!op.id) return false;
        own.add(op.id);
        break;
      case "room.update":
      case "room.remove":
        if (!own.has(op.room)) return false;
        break;
      case "frame.add":
        if (!own.has(op.room)) return false;
        if (op.id) ownFrames.add(op.id);
        if (op.next && !ownFrames.has(op.next)) return false;
        break;
      case "frame.update":
        if (!ownFrames.has(op.frame) || (op.room !== undefined && !own.has(op.room))) return false;
        if (op.next && !ownFrames.has(op.next)) return false;
        break;
      case "frame.remove":
      case "node.add":
      case "node.update":
      case "node.move":
      case "node.remove":
        if (!ownFrames.has(op.frame)) return false;
        break;
      case "room.current":
      case "room.merge":
        return false;
    }
  }
  return true;
}

/** One line per operation, for a pending change's summary and a version's title. */
export function describeOps(doc: CanvasDoc, ops: CanvasOp[]): string {
  const name = (frameId: string) => doc.frames.find((frame) => frame.id === frameId)?.name ?? frameId;
  const roomName = (roomId: string) => doc.rooms.find((room) => room.id === roomId)?.title ?? roomId;
  const lines = ops.map((op) => {
    switch (op.op) {
      case "room.add": return `Added ${op.role === "app" ? "the app room" : `direction "${op.title}"`}`;
      case "room.update": return `Edited "${roomName(op.room)}"`;
      case "room.remove": return `Removed "${roomName(op.room)}"`;
      case "room.current": return `Made "${roomName(op.room)}" current`;
      case "room.merge": return `Added "${roomName(op.room)}" to the app`;
      case "rooms.combine": return `Combined ${op.frames.length} frame${op.frames.length === 1 ? "" : "s"} into "${op.title}"`;
      case "frame.add": return `Added ${op.name || op.heading || "a frame"}`;
      case "frame.update": return `Edited ${name(op.frame)}`;
      case "frame.remove": return `Removed ${name(op.frame)}`;
      case "node.add": return `Added ${op.node.name || op.node.role || op.node.type} to ${name(op.frame)}`;
      case "node.update": return `Edited ${op.node} on ${name(op.frame)}`;
      case "node.move": return `Moved ${op.node} on ${name(op.frame)}`;
      case "node.remove": return `Removed ${op.node} from ${name(op.frame)}`;
    }
  });
  const unique = [...new Set(lines)];
  return unique.length <= 3 ? unique.join(" · ") : `${unique.slice(0, 2).join(" · ")} and ${unique.length - 2} more changes`;
}

export function versionOf(doc: CanvasDoc, title: string, author: Author, at: string): CanvasVersion {
  return { revision: doc.revision, title, author, at, rooms: doc.rooms, frames: doc.frames };
}
