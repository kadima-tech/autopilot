import type { HarnessDefinition } from "./types";

/**
 * Harnesses Autopilot detects and lists but cannot drive yet: no adapter, no
 * accounts, no design. Giving one an adapter means moving it into its own
 * module beside the others.
 */
export const DETECTION_ONLY_HARNESSES: HarnessDefinition[] = [
  {
    id: "gemini",
    name: "Gemini CLI",
    binaries: ["gemini"],
    adapter: null,
    homepage: "https://github.com/google-gemini/gemini-cli",
    versionArgs: ["--version"],
  },
  {
    id: "cursor-agent",
    name: "Cursor Agent",
    binaries: ["cursor-agent"],
    adapter: null,
    homepage: "https://cursor.com/cli",
    versionArgs: ["--version"],
  },
  {
    id: "crush",
    name: "Crush",
    binaries: ["crush"],
    adapter: null,
    homepage: "https://github.com/charmbracelet/crush",
    versionArgs: ["--version"],
  },
  {
    id: "amp",
    name: "Amp",
    binaries: ["amp"],
    adapter: null,
    homepage: "https://ampcode.com",
    versionArgs: ["--version"],
  },
  {
    id: "aider",
    name: "Aider",
    binaries: ["aider"],
    adapter: null,
    homepage: "https://aider.chat",
    versionArgs: ["--version"],
  },
  {
    id: "goose",
    name: "Goose",
    binaries: ["goose"],
    adapter: null,
    homepage: "https://block.github.io/goose",
    versionArgs: ["--version"],
  },
  {
    id: "qwen",
    name: "Qwen Code",
    binaries: ["qwen"],
    adapter: null,
    homepage: "https://github.com/QwenLM/qwen-code",
    versionArgs: ["--version"],
  },
  {
    id: "droid",
    name: "Droid",
    binaries: ["droid"],
    adapter: null,
    homepage: "https://factory.ai",
    versionArgs: ["--version"],
  },
];
