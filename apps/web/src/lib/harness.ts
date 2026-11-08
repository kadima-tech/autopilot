import type { HarnessInstance, HarnessUsage } from "@autopilot/contracts";

/**
 * Small presentation helpers for harness instances.
 *
 * The login command belongs in the UI, not in a runtime payload: it is advice
 * about the harness CLI, and the directory is the only run-specific part.
 */

const LOGIN: Record<string, { command: string; configDirEnv: string | null }> = {
  claude: { command: "claude /login", configDirEnv: "CLAUDE_CONFIG_DIR" },
  codex: { command: "codex login", configDirEnv: "CODEX_HOME" },
  grok: { command: "grok login", configDirEnv: "GROK_HOME" },
};

/** Quote a path for a POSIX shell, leaving ordinary paths untouched. */
export function shellQuote(value: string): string {
  if (/^[A-Za-z0-9_@%+=:,./-]+$/.test(value)) return value;
  return `'${value.replace(/'/g, `'\\''`)}'`;
}

/**
 * The command that signs this instance in, scoped to its own config directory
 * when it has one. Null when the harness has no known login command.
 */
export function harnessLoginCommand(harnessId: string, configPath: string | null): string | null {
  const login = LOGIN[harnessId];
  if (!login) return null;
  if (!login.configDirEnv || !configPath) return login.command;
  return `${login.configDirEnv}=${shellQuote(configPath)} ${login.command}`;
}

/**
 * Whether a usage problem is specifically a missing/expired sign-in, which the
 * user can fix by running the harness's login command. Other unavailable
 * states (no usage endpoint, provider errors) are not login problems.
 */
export function needsSignIn(usage: HarnessUsage): boolean {
  if (usage.status === "ok") return false;
  return /sign[- ]?in|log[- ]?in|login|credential|oauth|expired/i.test(usage.detail ?? "");
}

/** One-line description for an instance tag: configured vs merely detected. */
export function instanceKind(instance: HarnessInstance): "configured" | "ambient" {
  return instance.profileId ? "configured" : "ambient";
}
