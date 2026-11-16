import { defineWorkerPlugin } from "../../workers/runtime-agent/src/plugins";
import { DETECTION_ONLY_HARNESSES } from "./definition";

export default defineWorkerPlugin({
  setup(host) {
    for (const definition of DETECTION_ONLY_HARNESSES) host.harnesses.define(definition);
  },
});
