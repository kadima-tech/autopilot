import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { dsh } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(dsh);
  },
});
