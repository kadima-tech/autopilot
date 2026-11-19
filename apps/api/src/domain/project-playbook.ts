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
  /** How to build it. */
  build?: string;
  /** How to run the tests. */
  test?: string;
  /** Command that writes one screenshot of a screen: `{out}` and `{route}`. */
  capture?: string;
  /**
   * Fixture or component render command the end-of-run capture tries when the
   * real window cannot repaint (a headless worker, a locked or asleep screen).
   * Same placeholders as `capture`.
   */
  captureFallback?: string;
  /** Surface label the automatic screenshot caption states, like "Workstream activity". */
  captureSurface?: string;
  /** Screen name or route passed to `capture`/`captureFallback` as `{route}`. */
  captureRoute?: string;
  /** Rules agents follow in this project, like an AGENTS.md managed here. */
  rules?: string;
}

const FIELDS = [
  "toolchains",
  "run",
  "runFake",
  "runReal",
  "build",
  "test",
  "capture",
  "captureFallback",
  "captureSurface",
  "captureRoute",
  "rules",
] as const;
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
  ["build", "Build it"],
  ["test", "Run the tests"],
  ["capture", "Take a screenshot"],
  ["captureFallback", "Take a screenshot without a repainting window"],
  ["captureSurface", "The surface a screenshot shows"],
  ["captureRoute", "The screen or route a screenshot shows"],
  ["rules", "Rules for agents"],
];

/** The playbook as prompt text, or an empty string when the project has none. */
export function playbookPrompt(playbook: ProjectPlaybook): string {
  const lines = LABELS.filter(([key]) => playbook[key]).map(([key, label]) => `### ${label}\n${playbook[key]}`);
  return lines.length ? `\nProject playbook (how to work in this project; follow its rules):\n${lines.join("\n\n")}` : "";
}

/** What a reviewer can run from the playbook, and the playbook field each reads. */
export const VERIFY_ACTIONS = ["test", "run", "fake", "real", "capture"] as const;
export type VerifyAction = (typeof VERIFY_ACTIONS)[number];

const VERIFY_FIELD: Record<VerifyAction, keyof ProjectPlaybook> = {
  test: "test",
  run: "run",
  fake: "runFake",
  real: "runReal",
  capture: "capture",
};

const VERIFY_NAME: Record<VerifyAction, string> = {
  test: "run the tests",
  run: "run the app",
  fake: "run the app with fake data",
  real: "run the app with real data",
  capture: "take a screenshot",
};

/** The command a playbook gives for an action, or why it has none. */
export function verifyCommand(
  playbook: ProjectPlaybook,
  action: VerifyAction,
): { ok: true; command: string } | { ok: false; error: string } {
  const command = playbook[VERIFY_FIELD[action]];
  return command
    ? { ok: true, command }
    : { ok: false, error: `This project's playbook has no command to ${VERIFY_NAME[action]}. Add \`${VERIFY_FIELD[action]}\` to the project's playbook.` };
}

/** The operations a playbook offers, so a screen shows only the buttons that can run. */
export function availableVerifyActions(playbook: ProjectPlaybook): VerifyAction[] {
  return VERIFY_ACTIONS.filter((action) => Boolean(playbook[VERIFY_FIELD[action]]));
}
