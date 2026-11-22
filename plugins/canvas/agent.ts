import type { AgentExtension, PluginTool } from "@autopilot/plugin-api";
import { z } from "zod";
import { CanvasError, type CanvasDoc } from "./canvas";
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

/**
 * How the app room is built: every screen rebuilt from canvas elements, the
 * screenshot only a reference the agent looks at. Worded once for the
 * instructions and the capture tool.
 */
export const APP_DISCOVERY = [
  `Mapping the app: the app room shows the product as it is, every screen rebuilt as a design frame (kind "design") from canvas elements so each part can be selected and edited; never put a screenshot or an HTML page in the app room.`,
  `Create the room with room.add id "app", role "app" when it is missing. To see a screen, render it with ${CAPTURE_TOOL}: it returns the screenshot as a file to open as your reference and never changes the canvas.`,
  "Rebuild what you see at the screenshot's size (its width and height in points): the window chrome, navigation, sidebars, lists, cards, tabs, inputs, buttons, badges and text, with the real labels and colours (hex where the tokens differ). One frame per screen, laid out left to right in the order a user meets them, one row per area; set heading to what the screen is for, action to the control that leads on and next to the frame it opens, so the flow links stay.",
  `Send a screen as one frame.add with its whole design, then fix details with node operations. Where an element cannot express something on the screen (for example scrolling, a chart, a gradient, a code view), use the nearest element, write the gap in the frame's note starting "Gap:" and list the gaps in your reply.`,
].join(" ");

/** What the canvas agent is told, on top of the platform's canvas agent rules. */
export const AGENT_INSTRUCTIONS: AgentExtension = {
  role: "canvas",
  instructions: [
    `The design canvas is your shared workspace with the user. Read it first with ${READ_TOOL}; change it only with ${APPLY_TOOL}. Rooms with role "app" hold the product as it is; "proposal" rooms are directions for a feature.`,
    APP_DISCOVERY,
    "Design shotgun: for a new feature or a request with more than one reasonable answer, propose two to four distinct directions, each its own proposal room with the same feature name, a one-line brief and linked frames for the flow. Give rooms and frames ids so links can name them. Your new proposal rooms appear at once as alternatives; changes to the app room or to rooms the user owns or has made current wait for the user to apply them, so say what you proposed and let them choose.",
    "When the user picks a direction or asks to combine frames from several, use room.current, rooms.combine and room.merge as they ask. Build screens as design frames; use image frames with a URL or data URI only for generated images in proposals, and open the images the user attaches when they are references for a screen.",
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

export function canvasTools(store: () => CanvasStore, render: ScreenRenderer, log: (message: string) => void = () => {}, now: () => number = Date.now): PluginTool[] {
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
      description: "Screenshot one screen of the project's product with its playbook's capture command, as a reference for rebuilding it from canvas elements. It never changes the canvas.",
      usage: `autopilot tool ${CAPTURE_TOOL} '{"screen":"<route or screen name>"}' — renders the screen and returns {screen, files:[{name, path}]}: open the PNG at path as your reference. Returns {state:"rendering"} when it is still rendering (call again with the same screen to collect it), or {error}.`,
      permission: "design:read",
      parameters: [{ name: "screen", type: "string", description: "The screen to render: its route or name, as the playbook's capture command takes it.", required: true }],
      roles: ROLES,
      async handler(input, context) {
        const parsed = CaptureInput.safeParse(input ?? {});
        if (!parsed.success) return { error: `The capture is not valid: ${parsed.error.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}` };
        const { screen } = parsed.data;
        const work = rendering(`${context.projectId}\u0000${screen}`, () => render(context.projectId, screen))
          .then((png) => referenceResult(screen, png))
          .catch((err: unknown) => ({ error: err instanceof Error ? err.message : String(err) }));
        const waited = await Promise.race([work, new Promise<null>((resolve) => setTimeout(resolve, CAPTURE_WAIT_MS, null).unref?.())]);
        return waited ?? { state: "rendering", screen, note: `"${screen}" is still rendering. Call ${CAPTURE_TOOL} again with the same screen in a minute to collect it.` };
      },
    },
  ];
}
