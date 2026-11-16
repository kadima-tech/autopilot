// Loaded before the worker's tests (and the harness plugins' tests): puts
// the built-in harnesses in effect the way the worker does when it starts.
import { loadBuiltinWorkerPlugins } from "./plugins";

await loadBuiltinWorkerPlugins();
