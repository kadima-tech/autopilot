import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { linearIntegrationDriver } from "./linear";

export default defineTrustedPlugin({
  setup(host) {
    host.trackers.register(linearIntegrationDriver);
  },
});
