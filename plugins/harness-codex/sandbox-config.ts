/**
 * Configuration Codex needs for the sandbox a run uses.
 *
 * `workspace-write` blocks the network by default. An Autopilot run reaches
 * the control plane over HTTP for every tool it is given (opening a change,
 * planning actions, memory, plugin tools), so with the network blocked each
 * of them failed with "could not reach the control plane". The sandbox still
 * confines writes to the worktree.
 */
export function sandboxConfig(sandbox: string): string[] {
  return sandbox === "workspace-write" ? ["-c", "sandbox_workspace_write.network_access=true"] : [];
}
