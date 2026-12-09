
/** One git configuration entry passed through `GIT_CONFIG_KEY_<n>` / `GIT_CONFIG_VALUE_<n>`. */
export type GitConfigEntry = [key: string, value: string];

/**
 * What a worker needs to reach a forge with git: the forge's credential as
 * environment variables and git configuration (credential helpers, URL
 * rewrites). It travels sealed to the runtime's key (`LeaseGitForge.access`).
 */
export interface ForgeGitAccess {
  env: Record<string, string>;
  config: GitConfigEntry[];
}
