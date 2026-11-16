import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { antigravity } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(antigravity);
  },
});
