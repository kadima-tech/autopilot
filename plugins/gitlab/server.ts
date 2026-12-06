import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { gitlab } from "./forge";

export default defineTrustedPlugin({
  setup(host) {
    host.forges.register(gitlab);
  },
});
