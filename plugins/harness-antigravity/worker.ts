import { defineWorkerPlugin } from "../../workers/runtime-agent/src/plugins";
import { antigravity } from "./definition";
import { antigravityModule } from "./module";

export default defineWorkerPlugin({
  setup(host) {
    host.harnesses.define(antigravity);
    host.harnesses.module(antigravityModule);
  },
});
