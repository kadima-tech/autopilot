import type { HarnessDefinition } from "@autopilot/contracts";

/** Antigravity. */
export const antigravity: HarnessDefinition = {
  catalogOrder: 40,
  id: "antigravity",
  name: "Antigravity",
  binaries: ["agy", "antigravity"],
  adapter: "antigravity",
  homepage: "https://antigravity.google",
  versionArgs: ["--version"],
  settings: [
    {
      key: "mode",
      label: "Execution mode",
      type: "select",
      options: ["accept-edits", "plan"],
      default: "accept-edits",
      help: "Antigravity's session mode (--mode).",
    },
    {
      key: "effort",
      label: "Reasoning effort",
      type: "select",
      options: ["low", "medium", "high"],
      default: "medium",
      help: "Reasoning effort for the session (--effort).",
    },
  ],
  configLayout: {
    dirs: [".antigravity", ".config/antigravity"],
    configDirEnv: null,
    subdir: null,
    profileFiles: { files: ["settings.json", "config.json", "AGENTS.md"], dirs: ["skills", "agents"] },
  },
  design: { modes: ["annotated-spec", "html-prototype"], needs: ["text", "files", "html"] },
};
