import { defineWorkerPlugin } from "../../workers/runtime-agent/src/plugins";
import { dsh } from "./definition";
import { dshModule } from "./module";

export default defineWorkerPlugin({
  setup(host) {
    host.harnesses.define(dsh);
    host.harnesses.module(dshModule);
  },
});
