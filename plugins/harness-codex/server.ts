import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { codex } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(codex);
  },
});
