import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { grok } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(grok);
  },
});
