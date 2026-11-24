import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { DISCOVERY_AGENT, DISCOVERY_CAPABILITY } from "./assess";
import { handleTicketReady } from "./handle";

/**
 * Discovery's server half. Installing it does not add a node to any project.
 * A project opts in by listing `autopilot.discovery/agent` and linking
 * `ticket.ready` to it.
 */
export default defineTrustedPlugin({
  setup(host) {
    host.workflow?.handle({
      agent: DISCOVERY_AGENT,
      capability: DISCOVERY_CAPABILITY,
      event: "ticket.ready",
      handle: (ctx) => handleTicketReady(host.core.db, ctx.projectId, ctx.payload),
    });
  },
});
