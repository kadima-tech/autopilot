import type { HarnessDefinition } from "@autopilot/contracts";
import definitions from "./definition.json";

/**
 * Harnesses Autopilot detects and lists but cannot drive yet: no adapter, no
 * accounts, no design. Giving one an adapter means moving it into its own
 * module beside the others.
 */
export const DETECTION_ONLY_HARNESSES: HarnessDefinition[] = definitions as HarnessDefinition[];
