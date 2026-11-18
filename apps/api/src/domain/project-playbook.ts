/**
 * A project's playbook: the README-level facts an agent needs to work in it,
 * plus the rules it follows. It lives in the project's own configuration
 * (`configuration.playbook`, written with `project.update`), so every project
 * says how it is built, run, tested and screenshotted and nothing is a global
 * setting tied to one product.
 *
 * Commands are run without a shell, in the project's checkout. `{out}` in
 * `capture` is the PNG to write and `{route}` the screen to show.
 */
export const PLAYBOOK_KEY = "playbook";

export interface ProjectPlaybook {
  /** Toolchains the project needs (compilers, package managers, system tools). */
  toolchains?: string;
  /** How to run the application. */
  run?: string;
  /** How to run it with fake (seeded) data. */
  runFake?: string;
  /** How to run it with real data. */
  runReal?: string;
  /** How to run the tests. */
  test?: string;
  /** Command that writes one screenshot of a screen: `{out}` and `{route}`. */
  capture?: string;
  /** Rules agents follow in this project, like an AGENTS.md managed here. */
  rules?: string;
}

const FIELDS = ["toolchains", "run", "runFake", "runReal", "test", "capture", "rules"] as const;
const MAX_FIELD = 20_000;

export function projectPlaybook(configuration: unknown): ProjectPlaybook {
  let value: unknown = configuration;
  if (typeof value === "string") {
    try {
      value = JSON.parse(value);
    } catch {
      return {};
    }
  }
  const raw = value && typeof value === "object" ? (value as Record<string, unknown>)[PLAYBOOK_KEY] : null;
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const out: ProjectPlaybook = {};
  for (const field of FIELDS) {
    const text = (raw as Record<string, unknown>)[field];
    if (typeof text === "string" && text.trim()) out[field] = text.trim().slice(0, MAX_FIELD);
  }
  return out;
}

const LABELS: Array<[keyof ProjectPlaybook, string]> = [
  ["toolchains", "Toolchains"],
  ["run", "Run the application"],
  ["runFake", "Run with fake data"],
  ["runReal", "Run with real data"],
  ["test", "Run the tests"],
  ["capture", "Take a screenshot"],
  ["rules", "Rules for agents"],
];

/** The playbook as prompt text, or an empty string when the project has none. */
export function playbookPrompt(playbook: ProjectPlaybook): string {
  const lines = LABELS.filter(([key]) => playbook[key]).map(([key, label]) => `### ${label}\n${playbook[key]}`);
  return lines.length ? `\nProject playbook (how to work in this project; follow its rules):\n${lines.join("\n\n")}` : "";
}
