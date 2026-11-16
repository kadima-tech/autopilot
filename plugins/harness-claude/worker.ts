import { defineWorkerPlugin } from "../../workers/runtime-agent/src/plugins";
import { claude } from "./definition";
import { claudeModule } from "./module";

export default defineWorkerPlugin({
  setup(host) {
    host.harnesses.define(claude);
    host.harnesses.module(claudeModule);
  },
});
