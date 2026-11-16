import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { dsh } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(dsh);
  },
});
