/**
 * Configuration Codex needs for the sandbox a run uses.
 *
 * `workspace-write` blocks the network by default. An Autopilot run reaches
 * the control plane over HTTP for every tool it is given (opening a change,
 * planning actions, memory, plugin tools), so with the network blocked each
 * of them failed with "could not reach the control plane". The sandbox still
 * confines writes to the worktree.
 */
export function sandboxConfig(sandbox: string, writableRoots: readonly string[] = []): string[] {
  if (sandbox !== "workspace-write") return [];
  return [
    "-c",
    "sandbox_workspace_write.network_access=true",
    // Directories outside the worktree the run may write to, such as the
    // per-project toolchain home where the agent installs a missing compiler.
    ...(writableRoots.length ? ["-c", `sandbox_workspace_write.writable_roots=${JSON.stringify(writableRoots)}`] : []),
  ];
}

/** The directories a run may write besides its worktree. */
export function writableRootsFor(env: Record<string, string | undefined>): string[] {
  return env.AUTOPILOT_TOOLCHAIN_HOME ? [env.AUTOPILOT_TOOLCHAIN_HOME] : [];
}
