import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { DETECTION_ONLY_HARNESSES } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    for (const definition of DETECTION_ONLY_HARNESSES) host.harnesses.define(definition);
  },
});
