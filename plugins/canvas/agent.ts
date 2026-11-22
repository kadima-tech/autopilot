import type { AgentExtension, PluginTool } from "@autopilot/plugin-api";
import { z } from "zod";
import { CanvasError, MAX_IMAGE, type CanvasDoc, type CanvasOp } from "./canvas";
import { DESIGN_GUIDE, DESIGN_TOKENS } from "./design";
import type { CanvasStore } from "./store";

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
  'room.add {id, title, brief?, feature?, role?:"proposal"|"app"}',
  "room.update {room, title?, brief?, feature?}",
  "room.remove {room}",
  "room.current {room}",
  "room.merge {room}",
  "rooms.combine {id, title, frames:[frameId…], feature?}",
  'frame.add {id, room, name, heading?, detail?, action?, next?, x?, y?, note?, kind?:"screen"|"design"|"html"|"image", design?, html?, image?}',
  "frame.update {frame, …any frame.add field; next:null unlinks}",
  "frame.remove {frame}",
  "node.add {frame, parent, node, index?}",
  "node.update {frame, node, set:{…properties; null clears one}}",
  "node.move {frame, node, parent, index?}",
  "node.remove {frame, node}",
].join("; ");

/** What the canvas agent is told, on top of the platform's canvas agent rules. */
export const AGENT_INSTRUCTIONS: AgentExtension = {
  role: "canvas",
  instructions: [
    `The design canvas is your shared workspace with the user. Read it first with ${READ_TOOL}; change it only with ${APPLY_TOOL}. Rooms with role "app" hold the product as it is; "proposal" rooms are directions for a feature.`,
    `Rendering the app: when the app room is missing screens, or the user asks to see the product as it is, render them with ${CAPTURE_TOOL}, one screen per call, into frames of the app room (create it with room.add id "app", role "app" first). Lay frames out left to right in the order a user meets them, one row per area, and link them with next. For a direction, build each screen as a design frame (kind "design"), its elements editable on the canvas.`,
    "Design shotgun: for a new feature or a request with more than one reasonable answer, propose two to four distinct directions, each its own proposal room with the same feature name, a one-line brief and linked frames for the flow. Give rooms and frames ids so links can name them. Your new proposal rooms appear at once as alternatives; changes to the app room or to rooms the user owns or has made current wait for the user to apply them, so say what you proposed and let them choose.",
    "When the user picks a direction or asks to combine frames from several, use room.current, rooms.combine and room.merge as they ask. Build screens as design frames; use image frames with a URL or data URI only for generated images, and open the images the user attaches when they are references for a screen.",
    DESIGN_GUIDE,
  ].join(" "),
};

/** The document as the read tool returns it: HTML pages shortened, everything else as stored. */
export function readable(doc: CanvasDoc) {
  return {
    revision: doc.revision,
    rooms: doc.rooms,
    frames: doc.frames.map((frame) => ({
      ...frame,
      html: frame.html.length > HTML_PREVIEW ? `${frame.html.slice(0, HTML_PREVIEW)}… (${frame.html.length} characters; send the whole page to replace it)` : frame.html,
      image: frame.image.startsWith("data:") ? `${frame.image.slice(0, 40)}… (data URI)` : frame.image,
    })),
    pending: doc.pending ? { summary: doc.pending.summary, baseRevision: doc.pending.baseRevision } : null,
    tokens: DESIGN_TOKENS,
  };
}

/** Only the canvas agent works on the canvas; a role's grants can be widened in the tool library. */
const ROLES: PluginTool["roles"] = ["canvas"];

/** Renders one screen of the project's product to a PNG; throws a sentence the agent can act on. */
export type ScreenRenderer = (projectId: string, screen: string) => Promise<Buffer>;

const CaptureInput = z.object({
  screen: z.string().trim().min(1, "Name the screen (its route or name) to render").max(200),
  frame: z.object({
    id: z.string().trim().min(1).max(64),
    room: z.string().trim().min(1).max(64).optional(),
    name: z.string().trim().min(1).max(120).optional(),
    x: z.number().finite().optional(),
    y: z.number().finite().optional(),
    note: z.string().max(2000).optional(),
  }),
  title: z.string().max(200).optional(),
});

/** Apply an agent's batch and say what happened in the words the tools return. */
async function applyAsAgent(store: CanvasStore, projectId: string, ops: unknown, title?: string) {
  try {
    const outcome = await store.apply(projectId, ops, "agent", title);
    return outcome.state === "pending"
      ? { state: "pending", revision: outcome.canvas.revision, summary: outcome.summary, note: "Waiting for the user to apply it in the Canvas view." }
      : { state: "applied", revision: outcome.canvas.revision };
  } catch (err) {
    if (err instanceof CanvasError) return { error: err.message };
    if (err instanceof z.ZodError) return { error: `The operations are not valid: ${err.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}` };
    throw err;
  }
}

/** The op that puts a rendered screen into its frame: an update when the frame exists, else a new image frame. */
export function captureOp(doc: CanvasDoc, frame: z.infer<typeof CaptureInput>["frame"], screen: string, image: string): CanvasOp {
  const placed = { ...(frame.x === undefined ? {} : { x: frame.x }), ...(frame.y === undefined ? {} : { y: frame.y }), ...(frame.note === undefined ? {} : { note: frame.note }) };
  if (doc.frames.some((existing) => existing.id === frame.id)) {
    return { op: "frame.update", frame: frame.id, kind: "image", image, ...(frame.name ? { name: frame.name } : {}), ...placed };
  }
  if (!frame.room) throw new CanvasError(`There is no frame "${frame.id}" yet; name the room to add it to.`);
  return { op: "frame.add", id: frame.id, room: frame.room, name: frame.name ?? screen, kind: "image", image, ...placed };
}

export function canvasTools(store: () => CanvasStore, render: ScreenRenderer, log: (message: string) => void = () => {}): PluginTool[] {
  return [
    {
      id: "read",
      name: "Read the design canvas",
      description: "The project's design canvas: its rooms (the app and the proposed directions), frames and links.",
      usage: `autopilot tool ${READ_TOOL} '{}' — returns {revision, rooms, frames, pending, tokens}. Rooms with role "app" hold the product as it is; "proposal" rooms are directions for a feature. A frame's next is the frame its action leads to.`,
      permission: "design:read",
      parameters: [],
      roles: ROLES,
      async handler(_input, context) {
        return readable(await store().read(context.projectId));
      },
    },
    {
      id: "apply",
      name: "Change the design canvas",
      description: "Apply a batch of operations to the project's design canvas, the same operations the user's edits use.",
      usage: `autopilot tool ${APPLY_TOOL} '{"title":"…","ops":[…]}' — ops is a list, applied together or not at all: ${OPERATIONS}. Returns {state:"applied"} or {state:"pending"} when the user must apply it, or {error}.`,
      permission: "design:write",
      parameters: [
        { name: "ops", type: "array", description: "The operations, in order.", required: true },
        { name: "title", type: "string", description: "One line saying what the change does, shown in history.", required: false },
      ],
      roles: ROLES,
      async handler(input, context) {
        const body = (input ?? {}) as { ops?: unknown; title?: unknown };
        return applyAsAgent(store(), context.projectId, body.ops, typeof body.title === "string" ? body.title : undefined);
      },
    },
    {
      id: "capture",
      name: "Render a screen of the app",
      description: "Screenshot one screen of the project's product with its playbook's capture command and put it in an image frame on the canvas.",
      usage: `autopilot tool ${CAPTURE_TOOL} '{"screen":"<route or screen name>","frame":{"id":"<frame id>","room":"app","name":"<screen name>","x"?:0,"y"?:0}}' — renders the screen and puts it in that frame (an existing frame is updated, otherwise one is added to the room), reviewed like any apply. Returns the apply result, {state:"rendering"} when the screen is still rendering (it lands in the frame when done; read the canvas later), or {error}.`,
      permission: "design:write",
      parameters: [
        { name: "screen", type: "string", description: "The screen to render: its route or name, as the playbook's capture command takes it.", required: true },
        { name: "frame", type: "object", description: "The frame the screenshot goes in: id, and room and name for a new one; x and y optional.", required: true },
        { name: "title", type: "string", description: "One line for history.", required: false },
      ],
      roles: ROLES,
      async handler(input, context) {
        const parsed = CaptureInput.safeParse(input ?? {});
        if (!parsed.success) return { error: `The capture is not valid: ${parsed.error.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}` };
        const { screen, frame, title } = parsed.data;
        const projectId = context.projectId;
        const work = (async () => {
          const png = await render(projectId, screen);
          const image = `data:image/png;base64,${png.toString("base64")}`;
          if (image.length > MAX_IMAGE) throw new CanvasError(`The screenshot of "${screen}" is ${Math.round(png.length / 1024)} KB, larger than an image frame holds.`);
          const op = captureOp(await store().read(projectId), frame, screen, image);
          return applyAsAgent(store(), projectId, [op], title ?? `Rendered ${screen}`);
        })().catch((err: unknown) => ({ error: err instanceof Error ? err.message : String(err) }));
        const waited = await Promise.race([work, new Promise<null>((resolve) => setTimeout(resolve, CAPTURE_WAIT_MS, null).unref?.())]);
        if (waited) return waited;
        void work.then((result) => {
          if ("error" in result) log(`Rendering "${screen}" for the canvas failed: ${result.error}`);
        });
        return { state: "rendering", frame: frame.id, note: `"${screen}" is still rendering; it lands in frame "${frame.id}" when done. Read the canvas later to see it.` };
      },
    },
  ];
}
