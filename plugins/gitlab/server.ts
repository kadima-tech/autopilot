import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { gitlab } from "./forge";

export default defineTrustedPlugin({
  setup(host) {
    host.forges.register(gitlab);
  },
});
