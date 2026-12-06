import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { antigravity } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(antigravity);
  },
});
