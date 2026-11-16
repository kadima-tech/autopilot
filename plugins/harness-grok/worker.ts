import { defineWorkerPlugin } from "../../workers/runtime-agent/src/plugins";
import { grok } from "./definition";
import { grokModule } from "./module";

export default defineWorkerPlugin({
  setup(host) {
    host.harnesses.define(grok);
    host.harnesses.module(grokModule);
  },
});
