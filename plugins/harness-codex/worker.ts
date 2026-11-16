import { defineWorkerPlugin } from "../../workers/runtime-agent/src/plugins";
import { codex } from "./definition";
import { codexModule } from "./module";

export default defineWorkerPlugin({
  setup(host) {
    host.harnesses.define(codex);
    host.harnesses.module(codexModule);
  },
});
