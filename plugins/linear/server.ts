import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { linearAgentTools } from "./agent-tools";
import { linearIntegrationDriver } from "./linear";

export default defineTrustedPlugin({
  setup(host) {
    host.trackers.register(linearIntegrationDriver);
    // The project's connection, passed through to its agents by role.
    for (const tool of linearAgentTools(host.core.db)) host.tools.register(tool);
  },
});
