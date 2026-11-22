import type { AgentExtension, PluginTool } from "@autopilot/plugin-api";
import { z } from "zod";
import { CanvasError, type CanvasDoc } from "./canvas";
import { DESIGN_GUIDE, DESIGN_TOKENS } from "./design";
import type { CanvasStore } from "./store";

export const PLUGIN_ID = "autopilot.canvas";
export const READ_TOOL = `${PLUGIN_ID}.read`;
export const APPLY_TOOL = `${PLUGIN_ID}.apply`;

/** The breakout the canvas opens for its design agent; the title is how the agent knows it is that one. */
export const AGENT_TITLE = "Design canvas";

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

export const DISCOVERY_TITLE = "Map the app onto the design canvas";

/** The discovery pass's objective: replicate the product as it is into the canvas's app room. */
export function discoveryObjective(): string {
  return [
    "Build the project's design canvas from the product as it is today. This task changes no files: the canvas is the output, so make no commits and do not open a pull request.",
    `1. Read the canvas with \`autopilot tool ${READ_TOOL} '{}'\`. If it has an app room, extend it rather than starting again.`,
    "2. Discover the product's screens and how a user moves between them: read the routes, views and navigation in the code, and run or screenshot the app where the project playbook says how.",
    `3. Write one batch with \`autopilot tool ${APPLY_TOOL} '<json>'\`: a room.add with role "app" and id "app", then one frame.add per screen (name = the screen's name, heading and detail = what it shows, action = its primary action, next = the frame that action leads to). Lay the frames out left to right in the order a user meets them, one row per area of the app. Give every frame an id so the links can name it.`,
    `4. Give each frame a design (kind "design") that replicates the screen as elements, so the user can edit it on the canvas. ${DESIGN_GUIDE}`,
    "5. Finish with a short summary of the screens and flows you mapped and anything you could not reach.",
  ].join("\n");
}

/** What the canvas breakout is asked to focus on when it opens. */
export function agentProblem(projectName: string): string {
  return `Design ${projectName} together with the user on the project's design canvas. Use the ${PLUGIN_ID} tools to read and change the canvas; the user edits the same canvas in the Canvas view.`;
}

/** What the design agent is told, on top of the breakout's own rules. */
export const AGENT_INSTRUCTIONS: AgentExtension = {
  role: "breakout",
  instructions: [
    `When this breakout's title is "${AGENT_TITLE}", you are the project's design agent and the design canvas is your shared workspace with the user. Read it first with ${READ_TOOL}; change it only with ${APPLY_TOOL}.`,
    "Design shotgun: for a new feature or a request with more than one reasonable answer, propose two to four distinct directions, each its own proposal room with the same feature name, a one-line brief and linked frames for the flow. Give rooms and frames ids so links can name them. Your new proposal rooms appear at once as alternatives; changes to the app room or to rooms the user owns or has made current wait for the user to apply them, so say what you proposed and let them choose.",
    "When the user picks a direction or asks to combine frames from several, use room.current, rooms.combine and room.merge as they ask. Build screens as design frames; use image frames with a URL or data URI only for generated images.",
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

const ROLES: PluginTool["roles"] = ["breakout", "pm", "engineering"];

export function canvasTools(store: () => CanvasStore): PluginTool[] {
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
        try {
          const outcome = await store().apply(context.projectId, body.ops, "agent", typeof body.title === "string" ? body.title : undefined);
          return outcome.state === "pending"
            ? { state: "pending", revision: outcome.canvas.revision, summary: outcome.summary, note: "Waiting for the user to apply it in the Canvas view." }
            : { state: "applied", revision: outcome.canvas.revision };
        } catch (err) {
          if (err instanceof CanvasError) return { error: err.message };
          if (err instanceof z.ZodError) return { error: `The operations are not valid: ${err.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}` };
          throw err;
        }
      },
    },
  ];
}
