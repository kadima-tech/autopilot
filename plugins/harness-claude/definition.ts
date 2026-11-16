import type { HarnessDefinition } from "@autopilot/contracts";

/** Claude Code. */
export const claude: HarnessDefinition = {
  catalogOrder: 20,
  id: "claude",
  name: "Claude Code",
  binaries: ["claude"],
  adapter: "claude",
  homepage: "https://claude.com/claude-code",
  npmPackage: "@anthropic-ai/claude-code",
  versionArgs: ["--version"],
  settings: [
    {
      key: "permissionMode",
      label: "Permission mode",
      type: "select",
      options: ["acceptEdits", "bypassPermissions", "dontAsk", "plan"],
      default: "acceptEdits",
      help: "Claude's tool policy. Approval is decided by Autopilot before the run; interactive presets that would stop for a prompt are not offered.",
    },
    {
      key: "allowedTools",
      label: "Allowed tools",
      type: "text",
      placeholder: "Edit,Write,Bash(npm test)",
      help: "Comma-separated allow rules (--allowedTools).",
    },
    {
      key: "disallowedTools",
      label: "Disallowed tools",
      type: "text",
      placeholder: "Bash(rm:*)",
      help: "Comma-separated deny rules (--disallowedTools).",
    },
  ],
  shortName: "Claude",
  configLayout: {
    // ~/.claude plus any ~/.claude-<name> variant (personal, work, …).
    dirs: [".claude"],
    files: [".claude.json"],
    configDirEnv: "CLAUDE_CONFIG_DIR",
    subdir: null,
    profileFiles: {
      files: ["settings.json", "settings.local.json", "CLAUDE.md", "AGENTS.md", "keybindings.json"],
      dirs: ["agents", "commands", "skills", "rules", "output-styles"],
    },
    loginFiles: [".credentials.json", "credentials.json"],
  },
  aliases: ["claude-code", "claudecode"],
  localLogin: { command: "claude /login", homeEnv: "CLAUDE_CONFIG_DIR" },
  credentials: [
    {
      id: "claude-subscription",
      label: "Claude subscription",
      description: "A long-lived token from `claude setup-token`, drawn from your Claude plan.",
      billing: "subscription",
      storage: "vault",
      kind: "claude_code_oauth_token",
      envVar: "CLAUDE_CODE_OAUTH_TOKEN",
      fieldLabel: "Claude Code OAuth token",
      placeholder: "sk-ant-oat01-…",
      help: "Create a long-lived headless token with `claude setup-token`. The macOS keychain login is a refresh token and is refused.",
      maxLength: 4096,
      signIn: {
        command: ["claude", "setup-token"],
        homeEnv: "CLAUDE_CONFIG_DIR",
        outputPattern: "sk-ant-oat01-[A-Za-z0-9_-]+",
        terminal: true,
      },
    },
  ],
  design: { modes: ["annotated-spec", "html-prototype"], needs: ["text", "files", "html"] },
  fallbackRank: 1,
};
