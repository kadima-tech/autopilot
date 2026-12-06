import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { opencode } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(opencode);
  },
});
