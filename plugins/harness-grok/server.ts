import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { grok } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(grok);
  },
});
