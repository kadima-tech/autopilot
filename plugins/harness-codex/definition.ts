import type { HarnessDefinition } from "@autopilot/contracts";

/** Codex CLI. */
export const codex: HarnessDefinition = {
  catalogOrder: 30,
  id: "codex",
  name: "Codex CLI",
  binaries: ["codex"],
  adapter: "codex",
  homepage: "https://github.com/openai/codex",
  npmPackage: "@openai/codex",
  versionArgs: ["--version"],
  settings: [
    {
      key: "sandbox",
      label: "Sandbox",
      type: "select",
      options: ["workspace-write", "read-only", "danger-full-access"],
      default: "workspace-write",
      help: "Codex's sandbox policy (--sandbox). The worktree is the writable root; workspace-write is given network access so the run can reach Autopilot's tools. Approval is handled by Autopilot before the run, so Codex always runs with approval_policy=never.",
    },
  ],
  shortName: "Codex",
  configLayout: {
    dirs: [".codex"],
    configDirEnv: "CODEX_HOME",
    subdir: null,
    profileFiles: { files: ["config.toml", "AGENTS.md"], dirs: ["prompts"] },
    loginFiles: ["auth.json"],
  },
  aliases: ["codex-cli", "codexcli"],
  localLogin: { command: "codex login", homeEnv: "CODEX_HOME" },
  credentials: [
    {
      id: "chatgpt-subscription",
      label: "ChatGPT sign-in",
      description: "Your ChatGPT plan, refreshed by the credential broker.",
      billing: "subscription",
      storage: "broker",
      signIn: {
        command: ["codex", "login"],
        homeEnv: "CODEX_HOME",
        loginFile: "auth.json",
        fields: {
          secret: ["tokens.refresh_token"],
          accountId: ["tokens.account_id", 'jwt:tokens.id_token#"https://api.openai.com/auth".chatgpt_account_id'],
          email: ["jwt:tokens.id_token#email"],
          plan: ['jwt:tokens.id_token#"https://api.openai.com/auth".chatgpt_plan_type'],
        },
      },
      broker: {
        tokenEndpoint: "https://auth.openai.com/oauth/token",
        clientId: "app_EMoamEEZ73f0CkXaXp7hrann",
        scope: "openid profile email offline_access",
        identity: { claim: "https://api.openai.com/auth", accountId: "chatgpt_account_id", planType: "chatgpt_plan_type" },
      },
    },
    {
      id: "openai-api-key",
      label: "OpenAI API key",
      description: "A platform API key; billed as API credits.",
      billing: "credits",
      storage: "vault",
      kind: "openai_api_key",
      envVar: "OPENAI_API_KEY",
      fieldLabel: "OpenAI API key",
      placeholder: "sk-…",
      help: "Use a platform API key. A Codex `auth.json` login is a refresh token and is refused.",
      maxLength: 4096,
    },
  ],
  design: { modes: ["annotated-spec", "html-prototype"], needs: ["text", "files", "html"] },
  fallbackRank: 2,
};
