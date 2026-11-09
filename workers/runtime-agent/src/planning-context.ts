import { writeFile } from "node:fs/promises";
import { wrapPlanningContext } from "@autopilot/contracts";

/**
 * Write the PM turn's snapshot so a harness file reader can show all of it.
 *
 * The control plane already wraps the snapshot, but the file is the last place
 * before a harness sees it: a lease built by an older control plane, or a new
 * snapshot field with a long value, must not hide the rest of the context
 * behind a line-length truncation marker.
 */
export async function writePlanningContext(filePath: string, snapshot: string): Promise<void> {
  await writeFile(filePath, wrapPlanningContext(snapshot), { encoding: "utf8", mode: 0o600 });
}
