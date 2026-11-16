import type { HarnessDefinition } from "@autopilot/contracts";

/** DeepSeek Harness. */
export const dsh: HarnessDefinition = {
  catalogOrder: 60,
  id: "dsh",
  name: "DeepSeek Harness",
  binaries: ["dsh"],
  adapter: "dsh",
  homepage: "https://deepseek.com",
  versionArgs: ["--version"],
  settings: [
    {
      key: "profile",
      label: "DSH profile",
      type: "text",
      default: "headless",
      help: "Which DSH profile to boot (dsh --profile <name>).",
    },
    {
      key: "provider",
      label: "Model route",
      type: "select",
      options: ["deepseek-account", "deepseek-official"],
      default: "deepseek-account",
      help: "deepseek-account uses the app's own sign-in; deepseek-official needs DEEPSEEK_API_KEY.",
    },
    {
      key: "effort",
      label: "Reasoning effort",
      type: "select",
      options: ["low", "medium", "high"],
      default: "high",
      help: "Reasoning effort for the agent's default model.",
    },
    {
      key: "permissionMode",
      label: "Permission mode",
      type: "select",
      options: ["workspace-write", "read-only", "danger-full-access"],
      help: "Passed through to the headless profile (--permission-mode). DSH always runs with --approval-policy never; Autopilot owns the approval gate.",
    },
  ],
  extraPaths: [
    "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh",
    "~/.local/bin/dsh",
    "/usr/local/bin/dsh",
    "/opt/homebrew/bin/dsh",
  ],
  aliases: ["deepseek", "deepseek-harness"],
  credentials: [
    {
      id: "deepseek-api-key",
      label: "DeepSeek API key",
      description: "A DeepSeek platform key for the `deepseek-official` route; billed as API credits.",
      billing: "credits",
      storage: "vault",
      kind: "deepseek_api_key",
      envVar: "DEEPSEEK_API_KEY",
      fieldLabel: "DeepSeek API key",
      placeholder: "sk-…",
      help: "The DeepSeek API key used by the `deepseek-official` route.",
      maxLength: 4096,
    },
  ],
  design: { modes: ["annotated-spec", "html-prototype"], needs: ["text", "files", "html"] },
};
