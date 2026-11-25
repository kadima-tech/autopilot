import type { AgentExtension, PluginTool, ToolCallContext } from "@autopilot/plugin-api";
import { z } from "zod";
import { CanvasError, FRAME_STEP_X, FRAME_WIDTH, frameSize, type CanvasDoc, type CanvasFrame } from "./canvas";
import { DESIGN_GUIDE, DESIGN_SIZE, DESIGN_TOKENS } from "./design";
import type { CanvasStore } from "./store";
import { appFrames, canvasProject, roundsOf, ticketViews } from "./tickets";

export const PLUGIN_ID = "autopilot.canvas";
export const READ_TOOL = `${PLUGIN_ID}.read`;
export const APPLY_TOOL = `${PLUGIN_ID}.apply`;
export const CAPTURE_TOOL = `${PLUGIN_ID}.capture`;

/** The title of the canvas agent's conversation. */
export const AGENT_TITLE = "Design canvas";

/** How long a capture call waits for the screenshot before it finishes in the background. */
export const CAPTURE_WAIT_MS = 45_000;

/** How much of a frame's HTML the read tool returns; the agent sends whole pages back through apply. */
const HTML_PREVIEW = 1_500;

/** The operations, worded once for both tools' usage and the agent's instructions. */
const OPERATIONS = [
  'room.add {id, title, brief?, feature?, role?:"proposal"|"app", application?}',
  "room.update {room, title?, brief?, feature?}",
  "room.remove {room}",
  "room.current {room}",
  "room.merge {room}",
  "rooms.combine {id, title, frames:[frameId…], feature?}",
  'frame.add {id, room, name, heading?, detail?, action?, next?, x?, y?, note?, proposal?, kind?:"screen"|"design"|"html"|"image", design?, html?, image?}',
  "frame.update {frame, …any frame.add field; next:null unlinks}",
  "frame.remove {frame}",
  "node.add {frame, parent, node, index?}",
  "node.update {frame, node, set:{…properties; null clears one}}",
  "node.move {frame, node, parent, index?}",
  "node.remove {frame, node}",
].join("; ");

/**
 * Where frames go, worded once for the apply tool's usage and a ticket's
 * note: the agent places frames freely; the canvas only keeps them apart.
 */
export const PLACEMENT = [
  `Placement: x,y is a frame's top-left on the canvas, in canvas units, not design points.`,
  `Every frame is drawn ${FRAME_WIDTH} wide and as tall as its design scaled to that width (a ${DESIGN_SIZE.width}×${DESIGN_SIZE.height} screen is ${frameSize({ kind: "design", design: { id: "root", type: "box", ...DESIGN_SIZE } }).height} tall).`,
  `Put frames where they read best, for example ${FRAME_STEP_X} apart in a row, or leave x,y out to place one beside its room's last frame (a new room starts below everything).`,
  "A frame that would land on another is moved right until it is clear; move frames with frame.update x,y.",
].join(" ");

/**
 * How the app room is built: every screen rebuilt from canvas elements, the
 * screenshot only a reference the agent looks at. Worded once for the
 * instructions and the capture tool.
 */
export const APP_DISCOVERY = [
  `Mapping the app: the app room shows the product as it is, each screen rebuilt as a design frame from canvas elements so every part can be selected; never put a screenshot or HTML page in it. Create it with room.add id "app", role "app" when missing.`,
  `To see a screen, render it with ${CAPTURE_TOOL}: it returns the screenshot as a file to open as your reference and never changes the canvas.`,
  "Rebuild it at the screenshot's size in points: chrome, navigation, lists, tabs, inputs, buttons, badges and text, with real labels and colours. Lay frames out left to right in the order a user meets them; set action to the control that leads on and next to the frame it opens.",
  "Finish what was asked: map every screen (each tab and view reachable from the navigation) unless the user named some; never stop after the first screen to ask what next. Hand back only when all are done or one cannot be rendered, saying which.",
  `Send a screen as one frame.add, then fix details with node operations. Where elements cannot express something (scrolling, a chart, a code view…), use the nearest one, note it on the frame starting "Gap:" and list the gaps in your reply.`,
].join(" ");

/**
 * How a design ticket's sub-agent works on its isolated canvas: rounds as
 * rooms (shown as columns), proposals stacked in them. The canvas agent's
 * instructions are at the host's limit, so the read tool returns this as the
 * ticket's note, which the sub-agent's turn brief points at.
 */
export const TICKET_ROUNDS = [
  `On a design ticket's isolated canvas (${READ_TOOL} returns "ticket"), every change applies at once and never touches the app.`,
  `Your grounding is the application canvas: "app.screens" holds whole the app screens the ticket affects (ids in "app.grounding", the view it was picked up for first), "app.more" lists every other app screen; read any of them with ${READ_TOOL} '{"screens":[id…]}' for context or inspiration.`,
  "Base every proposal on the grounding screens as they are: keep their chrome, navigation, labels and tokens, and change only what the ticket asks. When no screen is grounded, first pick the screens the ticket affects from app.more and read them.",
  `Each round is a proposal room titled "Round N" with id "round_N". A proposal is one whole direction and may span several screens and flow states: give every frame of one proposal the same "proposal" id (for example "r1_a") and link them with "next"; a single-screen proposal needs no "proposal" id. Put two to four distinct proposals in a round, each named for its idea with a one-line detail. The user chooses a proposal, never one of its screens, so never split a multi-screen proposal across ids or leave half of it behind.`,
  `Iteration always spawns new proposals in a new round, never edits earlier rounds. The user's message names the mode: "change" (revise the named proposal as a new proposal), "reference" (use the named app screens as the starting point), "combine" (take the named elements from several proposals into one new proposal), "sketch" (build from the attached sketch), "edit" (the user edited a proposal directly: save the result as a new proposal in the new round), "area" (discuss and change only the selected area). Copy the source proposal's frames into the new round when the new proposal builds on them.`,
  "Leave x,y out so each round's proposals sit side by side in a row below the round before; if you place them yourself, give each its own spot.",
  "Add an image frame as a mock only when your harness can generate one; treat a sketch the user attaches as the starting point of the next round.",
  PLACEMENT,
].join(" ");

/** What the canvas agent is told, on top of the platform's canvas agent rules. */
export const AGENT_INSTRUCTIONS: AgentExtension = {
  role: "canvas",
  instructions: [
    `The design canvas is your shared workspace with the user. Read it first with ${READ_TOOL}; change it only with ${APPLY_TOOL}. Rooms with role "app" hold the product as it is; "proposal" rooms are directions for a feature.`,
    APP_DISCOVERY,
    "Design shotgun: for a new feature or an ambiguous request, propose two to four distinct directions, each its own proposal room with the same feature name, a one-line brief and linked frames for the flow. Give rooms and frames ids for links. New proposal rooms appear at once; changes to the app room or to rooms the user owns or made current wait for the user to apply them, so say what you proposed.",
    "When the user picks a direction or combines frames, use room.current, rooms.combine and room.merge as they ask. Build screens as design frames; use image frames with a URL or data URI only for generated images in proposals, and open the images the user attaches when they are references for a screen.",
    DESIGN_GUIDE,
  ].join(" "),
};

/** Which canvas a tool call works on: the project's, or the design ticket's isolated one its conversation is for. */
export interface CanvasTarget {
  key: string;
  /** The design ticket, with what its design context names for finding the app screens it affects. */
  ticket: { id: string; title: string; hints?: string[] } | null;
}

export type CanvasTargetResolver = (context: Pick<ToolCallContext, "projectId" | "conversationId">) => Promise<CanvasTarget>;

/** Without a resolver every call works on the project's canvas. */
const projectCanvas: CanvasTargetResolver = async (context) => ({ key: context.projectId, ticket: null });

/** The application canvas as a design ticket's sub-agent sees it: the screens it is grounded in, whole, and the rest by name. */
export interface AppGrounding {
  grounding: string[];
  screens: ReturnType<typeof shown>[];
  more: { id: string; name: string; application?: string }[];
  notFound?: string[];
}

/** A frame as the read tool returns it: HTML pages and data URIs shortened. */
function shown(frame: CanvasFrame) {
  return {
    ...frame,
    html: frame.html.length > HTML_PREVIEW ? `${frame.html.slice(0, HTML_PREVIEW)}… (${frame.html.length} characters; send the whole page to replace it)` : frame.html,
    image: frame.image.startsWith("data:") ? `${frame.image.slice(0, 40)}… (data URI)` : frame.image,
  };
}

/**
 * A design ticket's grounding on the application canvas: the app screens the
 * ticket affects, then any the sub-agent asked for, whole; every other app
 * screen by id and name.
 */
export async function appGrounding(store: CanvasStore, target: CanvasTarget, requested: string[] = []): Promise<AppGrounding> {
  const doc = await store.read(canvasProject(target.key));
  const frames = appFrames(doc);
  const affected = ticketViews(frames, await store.link(target.key), target.ticket?.hints ?? []);
  const asked = frames.filter((frame) => requested.includes(frame.id) && !affected.includes(frame));
  const whole = [...affected, ...asked];
  const notFound = requested.filter((id) => !frames.some((frame) => frame.id === id));
  return {
    grounding: affected.map((frame) => frame.id),
    screens: whole.map(shown),
    more: frames
      .filter((frame) => !whole.includes(frame))
      .map((frame) => {
        const application = doc.rooms.find((room) => room.id === frame.room)?.application;
        return { id: frame.id, name: frame.name, ...(application ? { application } : {}) };
      }),
    ...(notFound.length ? { notFound } : {}),
  };
}

/** The document as the read tool returns it: HTML pages shortened, everything else as stored; a ticket's canvas with its app grounding. */
export function readable(doc: CanvasDoc, ticket: CanvasTarget["ticket"] = null, app?: AppGrounding) {
  return {
    ...(ticket
      ? {
          ticket: { id: ticket.id, title: ticket.title, note: TICKET_ROUNDS },
          rounds: roundsOf(doc).map((round) => ({ room: round.room.id, number: round.number, proposals: round.proposals.map((unit) => ({ proposal: unit.key, frames: unit.frames.map((frame) => frame.id) })) })),
          ...(app ? { app } : {}),
        }
      : {}),
    revision: doc.revision,
    rooms: doc.rooms,
    frames: doc.frames.map(shown),
    pending: doc.pending ? { summary: doc.pending.summary, baseRevision: doc.pending.baseRevision } : null,
    tokens: DESIGN_TOKENS,
  };
}

const ReadInput = z.object({ screens: z.array(z.string().trim().min(1).max(64)).max(20).optional() });

/** Only the canvas agent works on the canvas; a role's grants can be widened in the tool library. */
const ROLES: PluginTool["roles"] = ["canvas"];

/** Renders one screen of the project's product to a PNG; throws a sentence the agent can act on. */
export type ScreenRenderer = (projectId: string, screen: string, workstreamId: string | null) => Promise<Buffer>;

const CaptureInput = z.object({
  screen: z.string().trim().min(1, "Name the screen (its route or name) to render").max(200),
});

/** How long a finished render is kept for the agent to collect after a capture call timed out. */
export const RENDER_KEEP_MS = 10 * 60_000;

/** A screen render, shared by the calls that ask for the same screen while it runs and kept a while after. */
interface Render {
  work: Promise<Buffer>;
  done?: number;
}

/** A file name for a screen's reference: its route or name as letters, digits and dashes. */
export function referenceName(screen: string): string {
  const slug = screen.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 60);
  return `${slug || "screen"}.png`;
}

/** The tool result carrying a render: the PNG as a file the `autopilot tool` command writes beside the agent. */
export function referenceResult(screen: string, png: Buffer) {
  return {
    screen,
    files: [{ name: referenceName(screen), mime: "image/png", data: png.toString("base64") }],
    note: "Open the file: it is a reference for rebuilding the screen from canvas elements, not something to put on the canvas.",
  };
}

/** Apply an agent's batch and say what happened in the words the tools return. */
async function applyAsAgent(store: CanvasStore, target: CanvasTarget, ops: unknown, title?: string) {
  try {
    const outcome = await store.apply(target.key, ops, "agent", title, false, Boolean(target.ticket));
    return outcome.state === "pending"
      ? { state: "pending", revision: outcome.canvas.revision, summary: outcome.summary, note: "Waiting for the user to apply it in the Canvas view." }
      : { state: "applied", revision: outcome.canvas.revision };
  } catch (err) {
    if (err instanceof CanvasError) return { error: err.message };
    if (err instanceof z.ZodError) return { error: `The operations are not valid: ${err.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}` };
    throw err;
  }
}

export function canvasTools(
  store: () => CanvasStore,
  render: ScreenRenderer,
  log: (message: string) => void = () => {},
  now: () => number = Date.now,
  target: CanvasTargetResolver = projectCanvas,
): PluginTool[] {
  const renders = new Map<string, Render>();
  const rendering = (key: string, start: () => Promise<Buffer>) => {
    for (const [other, kept] of renders) if (kept.done !== undefined && now() - kept.done > RENDER_KEEP_MS) renders.delete(other);
    let found = renders.get(key);
    if (!found) {
      const entry: Render = { work: start() };
      entry.work.then(
        () => (entry.done = now()),
        (err: unknown) => {
          renders.delete(key);
          log(`Rendering a screen for the canvas failed: ${err instanceof Error ? err.message : String(err)}`);
        },
      );
      renders.set(key, entry);
      found = entry;
    }
    return found.work;
  };
  return [
    {
      id: "read",
      name: "Read the design canvas",
      description: "The project's design canvas: its rooms (the app and the proposed directions), frames and links.",
      usage: `autopilot tool ${READ_TOOL} '{}' — returns {revision, rooms, frames, pending, tokens}. Rooms with role "app" hold the product as it is, one per application when the project has several (room.application); "proposal" rooms are directions for a feature, for the application they name. A frame's next is the frame its action leads to. On a design ticket's canvas it adds {ticket, rounds, app}: app.screens are the app screens the ticket affects; add '{"screens":[id…]}' to read others from app.more.`,
      permission: "design:read",
      parameters: [{ name: "screens", type: "array", description: "On a design ticket's canvas: ids of more app screens to read whole, from app.more.", required: false }],
      roles: ROLES,
      async handler(input, context) {
        const found = await target(context);
        const doc = await store().read(found.key);
        if (!found.ticket) return readable(doc);
        const parsed = ReadInput.safeParse(input ?? {});
        if (!parsed.success) return { error: `The read is not valid: ${parsed.error.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}` };
        return readable(doc, found.ticket, await appGrounding(store(), found, parsed.data.screens));
      },
    },
    {
      id: "apply",
      name: "Change the design canvas",
      description: "Apply a batch of operations to the project's design canvas, the same operations the user's edits use.",
      usage: `autopilot tool ${APPLY_TOOL} '{"title":"…","ops":[…]}' — ops is a list, applied together or not at all: ${OPERATIONS}. ${PLACEMENT} Returns {state:"applied"} or {state:"pending"} when the user must apply it, or {error}.`,
      permission: "design:write",
      parameters: [
        { name: "ops", type: "array", description: "The operations, in order.", required: true },
        { name: "title", type: "string", description: "One line saying what the change does, shown in history.", required: false },
      ],
      roles: ROLES,
      async handler(input, context) {
        const body = (input ?? {}) as { ops?: unknown; title?: unknown };
        return applyAsAgent(store(), await target(context), body.ops, typeof body.title === "string" ? body.title : undefined);
      },
    },
    {
      id: "capture",
      name: "Render a screen of the app",
      description: "Screenshot one screen of the project's product with its playbook's capture command, as a reference for rebuilding it from canvas elements. It never changes the canvas.",
      usage: `autopilot tool ${CAPTURE_TOOL} '{"screen":"<route or screen name>"}' — renders the screen and returns {screen, files:[{name, path}]}: open the PNG at path as your reference. Returns {state:"rendering"} when it is still rendering (call again with the same screen to collect it), or {error}.`,
      permission: "design:read",
      parameters: [{ name: "screen", type: "string", description: "The screen to render: its route or name, as the playbook's capture command takes it.", required: true }],
      roles: ROLES,
      async handler(input, context) {
        const parsed = CaptureInput.safeParse(input ?? {});
        if (!parsed.success) return { error: `The capture is not valid: ${parsed.error.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}` };
        const { screen } = parsed.data;
        const work = rendering(`${context.projectId}\u0000${context.workstreamId ?? ""}\u0000${screen}`, () => render(context.projectId, screen, context.workstreamId))
          .then((png) => referenceResult(screen, png))
          .catch((err: unknown) => ({ error: err instanceof Error ? err.message : String(err) }));
        const waited = await Promise.race([work, new Promise<null>((resolve) => setTimeout(resolve, CAPTURE_WAIT_MS, null).unref?.())]);
        return waited ?? { state: "rendering", screen, note: `"${screen}" is still rendering. Call ${CAPTURE_TOOL} again with the same screen in a minute to collect it.` };
      },
    },
  ];
}
