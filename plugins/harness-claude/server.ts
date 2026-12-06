import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { claude } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(claude);
  },
});
