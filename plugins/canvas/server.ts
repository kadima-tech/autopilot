import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { playbookScreenCapture, pngSizeError, type CaptureRuntimes } from "../../apps/plugin-host/src/domain/design-grounding";
import type { Db } from "../../apps/plugin-host/src/db";
import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { AGENT_INSTRUCTIONS, canvasTools, type ScreenRenderer } from "./agent";
import { canvasTarget, registerCanvasRoutes } from "./routes";
import { CanvasStore } from "./store";
import { canvasProject } from "./tickets";

/**
 * The design canvas's server half: the document and its versions in the
 * plugin's storage, the routes the Canvas view edits it through, and the
 * same operations as tools for the agents. Every change is announced as a
 * `canvas` stream hint so open views re-read.
 */
export default defineTrustedPlugin({
  setup(host) {
    const { db, store: events, runtimes } = host.core;
    // A design ticket's isolated canvas announces itself as its project's canvas.
    const store = new CanvasStore(host.storage, (key) => {
      events.publish({ kind: "canvas", projectId: canvasProject(key) });
    });
    current = store;
    for (const tool of canvasTools(started, playbookRenderer(db, runtimes), (message) => host.log(message), Date.now, canvasTarget(db))) host.tools.register(tool);
    host.agents?.extend(AGENT_INSTRUCTIONS);
  },
  // Registered once per process, before the plugin may have started; they
  // answer only while it is in effect and read the store of the latest setup.
  routes(app, { db, store }) {
    registerCanvasRoutes(app, db, started, () => store.publish({ kind: "board" }));
  },
});

let current: CanvasStore | undefined;

function started(): CanvasStore {
  if (!current) throw new Error("The design canvas has not started.");
  return current;
}

/**
 * A screen of the product, rendered by the project's playbook capture command
 * in a checkout of the repository: on the control plane's disk, else on a
 * connected computer that has one.
 */
export function playbookRenderer(db: Db, runtimes?: CaptureRuntimes): ScreenRenderer {
  return async (projectId, screen, workstreamId) => {
    const found = await playbookScreenCapture(db, projectId, null, runtimes, workstreamId);
    if (!found) throw new Error("This project's playbook has no screenshot command, so its screens cannot be rendered. Ask the user to add one (autopilot playbook set capture), or work from screenshots they attach.");
    if (!found.capture) throw new Error(found.missing ?? "The project's screenshot command cannot run here.");
    const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-canvas-"));
    try {
      const outFile = path.join(dir, "screen.png");
      await found.capture.capture({ url: screen, outFile, width: 1440, height: 900 });
      const png = await readFile(outFile);
      const problem = pngSizeError(png);
      if (problem) throw new Error(problem);
      return png;
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  };
}
