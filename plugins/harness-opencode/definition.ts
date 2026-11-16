import type { HarnessDefinition } from "@autopilot/contracts";

/** OpenCode. */
export const opencode: HarnessDefinition = {
  catalogOrder: 10,
  id: "opencode",
  name: "OpenCode",
  binaries: ["opencode"],
  adapter: "opencode",
  homepage: "https://opencode.ai",
  npmPackage: "opencode-ai",
  versionArgs: ["--version"],
  settings: [
    {
      key: "agent",
      label: "Agent",
      type: "text",
      placeholder: "build",
      help: "OpenCode agent to run as (--agent).",
    },
  ],
  configLayout: {
    dirs: [".config/opencode"],
    configDirEnv: "XDG_CONFIG_HOME",
    subdir: "opencode",
    profileFiles: { files: ["opencode.json", "opencode.jsonc", "AGENTS.md"], dirs: ["agent", "command", "skills"] },
  },
  aliases: ["open-code", "opencode-cli"],
  credentials: [
    {
      id: "opencode-api-key",
      label: "OpenCode provider key",
      description: "The provider key OpenCode uses; billed as API credits.",
      billing: "credits",
      storage: "vault",
      kind: "opencode_api_key",
      envVar: "OPENCODE_API_KEY",
      fieldLabel: "OpenCode provider API key",
      placeholder: "Provider key",
      help: "The provider key OpenCode should use for this profile.",
      maxLength: 4096,
    },
  ],
  design: { modes: ["annotated-spec", "html-prototype"], needs: ["text", "files", "html"] },
  fallbackRank: 3,
};
