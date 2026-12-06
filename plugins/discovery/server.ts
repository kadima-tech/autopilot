import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { DISCOVERY_AGENT, DISCOVERY_CAPABILITY } from "./assess";
import { handleTicketReady, onDiscoveryResult } from "./handle";

/**
 * Discovery's server half. Installing it does not add a node to any project.
 * A project opts in by listing `autopilot.discovery/agent` and linking
 * `ticket.ready` to it. The turn uses `role.discovery`; the plugin does not
 * choose the verdict.
 */
export default defineTrustedPlugin({
  setup(host) {
    host.turns?.handle({
      agent: DISCOVERY_AGENT,
      onResult: (result) => onDiscoveryResult(host.core.db, result),
    });
    host.workflow?.handle({
      agent: DISCOVERY_AGENT,
      capability: DISCOVERY_CAPABILITY,
      event: "ticket.ready",
      handle: (ctx) => handleTicketReady(host.core.db, ctx.projectId, ctx.payload, host.turns, ctx.delivery?.to),
    });
  },
});
