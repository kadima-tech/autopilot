import { defineWorkerPlugin } from "../../workers/runtime-agent/src/plugins";
import { opencode } from "./definition";
import { opencodeModule } from "./module";

export default defineWorkerPlugin({
  setup(host) {
    host.harnesses.define(opencode);
    host.harnesses.module(opencodeModule);
  },
});
