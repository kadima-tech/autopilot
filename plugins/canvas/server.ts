import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { AGENT_INSTRUCTIONS, canvasTools } from "./agent";
import { registerCanvasRoutes } from "./routes";
import { CanvasStore } from "./store";

/**
 * The design canvas's server half: the document and its versions in the
 * plugin's storage, the routes the Canvas view edits it through, and the
 * same operations as tools for the agents. Every change is announced as a
 * `canvas` stream hint so open views re-read.
 */
export default defineTrustedPlugin({
  setup(host) {
    const { db, store: events } = host.core;
    const store = new CanvasStore(host.storage, (projectId) => {
      events.bus.emit("message", { kind: "canvas", projectId });
    });
    current = store;
    for (const tool of canvasTools(started)) host.tools.register(tool);
    host.agents?.extend(AGENT_INSTRUCTIONS);
  },
  // Registered once per process, before the plugin may have started; they
  // answer only while it is in effect and read the store of the latest setup.
  routes(app, { db }) {
    registerCanvasRoutes(app, db, started);
  },
});

let current: CanvasStore | undefined;

function started(): CanvasStore {
  if (!current) throw new Error("The design canvas has not started.");
  return current;
}
