// The harness as the catalog describes it. Both halves of the plugin register
// this same object: the control plane to offer it, the worker to run it.
export const echo = {
  id: "echo",
  name: "Echo",
  // Detected wherever Node is installed, which is everywhere a worker runs.
  binaries: ["node"],
  versionArgs: ["--version"],
  homepage: "https://example.com/echo-harness",
  catalogOrder: 900,
};
