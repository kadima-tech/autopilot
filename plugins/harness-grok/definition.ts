import type { HarnessDefinition } from "@autopilot/contracts";

/** Grok Build. */
export const grok: HarnessDefinition = {
  catalogOrder: 50,
  id: "grok",
  name: "Grok Build",
  binaries: ["grok"],
  adapter: "grok",
  homepage: "https://x.ai",
  versionArgs: ["--version"],
  // Grok's own installer puts the CLI here without linking it onto PATH.
  extraPaths: ["~/.grok/bin/grok"],
  settings: [
    {
      key: "allow",
      label: "Allow rules",
      type: "text",
      placeholder: "Bash(npm test)",
      help: "Comma-separated permission allow rules (--allow). Approval is handled by Autopilot, so Grok always runs with --always-approve.",
    },
  ],
  shortName: "Grok",
  configLayout: {
    dirs: [".grok"],
    configDirEnv: null,
    subdir: null,
    profileFiles: { files: ["settings.json", "config.json", "AGENTS.md"], dirs: ["agents", "commands", "skills"] },
    loginFiles: ["auth.json"],
  },
  aliases: ["grok-build"],
  localLogin: { command: "grok login", homeEnv: "GROK_HOME" },
  credentials: [
    {
      id: "supergrok-subscription",
      label: "SuperGrok sign-in",
      description: "Your SuperGrok plan, refreshed by the credential broker.",
      billing: "subscription",
      storage: "broker",
      signIn: {
        command: ["grok", "login", "--oauth"],
        homeEnv: "HOME",
        loginFile: ".grok/auth.json",
        fields: {
          secret: ["*.refresh_token"],
          accountId: ["*.user_id", "*.principal_id"],
          email: ["*.email"],
        },
      },
      broker: {
        tokenEndpoint: "https://auth.x.ai/oauth2/token",
        clientId: "b1a00492-073a-47ea-816f-4c329264a828",
        scope: "openid profile email offline_access",
      },
    },
    {
      id: "xai-api-key",
      label: "xAI API key",
      description: "An xAI API key; billed as API credits.",
      billing: "credits",
      storage: "vault",
      kind: "xai_api_key",
      envVar: "XAI_API_KEY",
      fieldLabel: "xAI API key",
      placeholder: "xai-…",
      help: "The xAI API key Grok Build uses for this profile.",
      maxLength: 4096,
    },
  ],
  design: { modes: ["annotated-spec", "html-prototype"], needs: ["text", "files", "html"] },
};
