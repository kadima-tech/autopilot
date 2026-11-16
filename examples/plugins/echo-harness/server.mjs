// The control plane's half. It runs in a process of its own and only
// describes the harness; nothing here runs on a worker.
import { echo } from "./definition.mjs";

export default {
  setup(host) {
    // Hosts older than plugin harnesses have no `harnesses`; the plugin then provides nothing.
    host.harnesses?.define(echo);
  },
};
