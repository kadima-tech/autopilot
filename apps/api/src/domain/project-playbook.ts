/**
 * A project's playbook: the README-level facts an agent needs to work in it,
 * plus the rules it follows. It lives in the project's own configuration
 * (`configuration.playbook`, written with `project.update`), so every project
 * says how it is built, run, tested and screenshotted and nothing is a global
 * setting tied to one product.
 *
 * Commands are run without a shell, in the project's checkout. `{out}` in
 * `capture` is the PNG to write and `{route}` the screen to show.
 *
 * An operator writes it in the app; an agent that works out a missing command
 * records it with `autopilot playbook set` (`recordPlaybookEntry`). What an
 * agent recorded is marked as such (`recorded`: which run, when, its note)
 * until an operator changes that entry, so the user can review it.
 */
export const PLAYBOOK_KEY = "playbook";

export interface ProjectPlaybook {
  /** Toolchains the project needs (compilers, package managers, system tools). */
  toolchains?: string;
  /**
   * Installs the project's dependencies in a fresh checkout. The worker runs it
   * before the agent starts, again only when the lockfile changes; without one
   * it is worked out from the lockfile.
   */
  setup?: string;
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
  "setup",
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
  ["setup", "Install dependencies"],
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

/** The entries an agent may record: commands, never the rules it is itself bound by. */
export const PLAYBOOK_COMMAND_FIELDS = ["toolchains", "setup", "run", "runFake", "runReal", "build", "test", "capture"] as const;
export type PlaybookCommandField = (typeof PLAYBOOK_COMMAND_FIELDS)[number];

const RECORDED_KEY = "recorded";
const MAX_RECORDED_COMMAND = 2_000;
const MAX_RECORDED_NOTE = 1_000;

/** Who put an entry there, when it was an agent: shown beside the entry until an operator changes it. */
export interface PlaybookRecord {
  by: "agent";
  runId: string;
  workstreamId: string;
  at: string;
  /** Caveats the agent stated, such as what a capture does not show. */
  note?: string;
}

function asObject(value: unknown): Record<string, unknown> {
  let parsed = value;
  if (typeof parsed === "string") {
    try {
      parsed = JSON.parse(parsed);
    } catch {
      return {};
    }
  }
  return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? (parsed as Record<string, unknown>) : {};
}

/** One instruction as it reached a run, with the agent record that put it there. */
export interface ProjectPlaybookEntry {
  key: keyof ProjectPlaybook;
  label: string;
  value: string;
  note: string | null;
  recordedBy: string | null;
}

/** The entries a playbook holds, in prompt order. */
export function playbookEntries(
  playbook: ProjectPlaybook,
  records: Partial<Record<PlaybookCommandField, PlaybookRecord>> = {},
): ProjectPlaybookEntry[] {
  return LABELS.filter(([key]) => playbook[key]).map(([key, label]) => {
    const record = records[key as PlaybookCommandField];
    return {
      key,
      label,
      value: String(playbook[key]),
      note: record?.note ?? null,
      recordedBy: record?.runId ?? null,
    };
  });
}

/** The command entries the run was told it still lacks, by their prompt labels. */
export function playbookMissingLabels(playbook: ProjectPlaybook): string[] {
  const labels = new Map(LABELS);
  return (["run", "test", "capture"] as const)
    .filter((field) => !playbook[field])
    .map((field) => labels.get(field) ?? field);
}

/** The agent-recorded entries of a playbook, by field. */
export function playbookRecords(configuration: unknown): Partial<Record<PlaybookCommandField, PlaybookRecord>> {
  const raw = asObject(asObject(asObject(configuration)[PLAYBOOK_KEY])[RECORDED_KEY]);
  const out: Partial<Record<PlaybookCommandField, PlaybookRecord>> = {};
  for (const field of PLAYBOOK_COMMAND_FIELDS) {
    const record = asObject(raw[field]);
    if (record.by !== "agent" || typeof record.runId !== "string" || typeof record.at !== "string") continue;
    out[field] = {
      by: "agent",
      runId: record.runId,
      workstreamId: typeof record.workstreamId === "string" ? record.workstreamId : "",
      at: record.at,
      ...(typeof record.note === "string" && record.note.trim() ? { note: record.note.trim().slice(0, MAX_RECORDED_NOTE) } : {}),
    };
  }
  return out;
}

/**
 * A configuration with one playbook entry an agent worked out, or why the
 * entry is refused. The rest of the configuration is untouched.
 */
export function recordPlaybookEntry(
  configuration: unknown,
  input: { field?: unknown; command?: unknown; note?: unknown },
  source: { runId: string; workstreamId: string; at: string },
): { ok: true; configuration: Record<string, unknown>; field: PlaybookCommandField; replaced: boolean } | { ok: false; error: string } {
  const field = String(input.field ?? "").trim() as PlaybookCommandField;
  if (!PLAYBOOK_COMMAND_FIELDS.includes(field)) {
    return { ok: false, error: `Unknown playbook entry "${field}". An agent can record: ${PLAYBOOK_COMMAND_FIELDS.join(", ")}.` };
  }
  const command = String(input.command ?? "").trim();
  if (!command) return { ok: false, error: "Give the command to record (--command)." };
  if (command.length > MAX_RECORDED_COMMAND) return { ok: false, error: `The command is longer than ${MAX_RECORDED_COMMAND} characters.` };
  if (field === "capture" && !command.includes("{out}")) {
    return { ok: false, error: "A capture command must contain {out}, the PNG it writes ({route} is the screen to show)." };
  }
  const note = String(input.note ?? "").trim().slice(0, MAX_RECORDED_NOTE);
  const next = { ...asObject(configuration) };
  const playbook = { ...asObject(next[PLAYBOOK_KEY]) };
  const replaced = typeof playbook[field] === "string" && String(playbook[field]).trim() !== "";
  playbook[field] = command;
  playbook[RECORDED_KEY] = {
    ...asObject(playbook[RECORDED_KEY]),
    [field]: { by: "agent", runId: source.runId, workstreamId: source.workstreamId, at: source.at, ...(note ? { note } : {}) },
  };
  next[PLAYBOOK_KEY] = playbook;
  return { ok: true, configuration: next, field, replaced };
}

/**
 * An operator's save of a configuration: an entry they changed (or removed)
 * is theirs now, so its agent mark goes; an entry they left alone keeps it,
 * whatever the client sent for the marks.
 */
export function keepPlaybookRecords(previous: unknown, next: unknown): Record<string, unknown> {
  const out = { ...asObject(next) };
  if (!(PLAYBOOK_KEY in out) && !(PLAYBOOK_KEY in asObject(previous))) return out;
  const before = asObject(asObject(previous)[PLAYBOOK_KEY]);
  const playbook = { ...asObject(out[PLAYBOOK_KEY]) };
  const records = playbookRecords(previous);
  const kept: Record<string, PlaybookRecord> = {};
  for (const field of PLAYBOOK_COMMAND_FIELDS) {
    const record = records[field];
    const text = (value: unknown) => (typeof value === "string" ? value.trim() : "");
    if (record && text(playbook[field]) && text(playbook[field]) === text(before[field])) kept[field] = record;
  }
  delete playbook[RECORDED_KEY];
  if (Object.keys(kept).length) playbook[RECORDED_KEY] = kept;
  out[PLAYBOOK_KEY] = playbook;
  return out;
}

/** The playbook as prompt text, or an empty string when the project has none. */
export function playbookPrompt(
  playbook: ProjectPlaybook,
  records: Partial<Record<PlaybookCommandField, PlaybookRecord>> = {},
): string {
  const lines = LABELS.filter(([key]) => playbook[key]).map(([key, label]) => {
    const note = records[key as PlaybookCommandField]?.note;
    return `### ${label}\n${playbook[key]}${note ? `\nNote: ${note}` : ""}`;
  });
  return lines.length ? `\nProject playbook (how to work in this project; follow its rules):\n${lines.join("\n\n")}` : "";
}

/**
 * What an engineering run is told about keeping the playbook: it starts every
 * later run of the project, so a command worked out once is recorded once.
 * Names the entries the project still lacks.
 */
export function playbookRecordPrompt(playbook: ProjectPlaybook): string {
  const missing = (["run", "test", "capture"] as const).filter((field) => !playbook[field]);
  const state = missing.length
    ? `This project's playbook has no ${missing.join(", ")} entry yet. When you work out how to do that here, record it.`
    : "This project's playbook has run, test and capture entries. If one is wrong, or stops working, record the corrected command.";
  return `

## Keep the project playbook

The project playbook is what every run of this project starts with: how to run it, test it and take a screenshot. ${state}

    autopilot playbook set capture --command "<command that writes {out}>" --note "caveats, such as what the image does not show"
    autopilot playbook set test --command "<command>"
    autopilot playbook set run --command "<command>"

Entries: ${PLAYBOOK_COMMAND_FIELDS.join(", ")}. A command runs without a shell in the project's checkout, so it is one program and its arguments (wrap a pipeline in a script and commit the script). A capture command writes one PNG to {out}, shows the screen named by {route} when it takes one, and must work with the screen locked or asleep. Record a command only after you ran it and it worked, and only once it works from the project's main branch: if it depends on a change in this run, say so in --note. The user sees which run recorded an entry and can change it.`;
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
