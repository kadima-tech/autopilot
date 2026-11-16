import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { claude } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(claude);
  },
});
