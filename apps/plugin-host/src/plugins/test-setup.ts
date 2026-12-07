// Loaded before the plugin host's tests: puts the built-in harnesses in
// effect, as the server has them once its plugins have started. A test that
// needs a tracker, a forge or a plugin tool calls `startBuiltinPlugins`.
import { useBuiltinHarnesses } from "@autopilot/contracts/builtin-harnesses";

useBuiltinHarnesses();
