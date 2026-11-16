import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { codex } from "./definition";

export default defineTrustedPlugin({
  setup(host) {
    host.harnesses.define(codex);
  },
});
