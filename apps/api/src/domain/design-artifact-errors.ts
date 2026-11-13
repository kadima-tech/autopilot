import { DesignArtifactSchema, DesignQuestionsOutputSchema, type DesignArtifact, type DesignQuestion } from "@autopilot/contracts";

/** The fields of a zod issue this module reads; zod's own issue type satisfies it. */
export interface ArtifactIssue {
  code: string;
  path: readonly PropertyKey[];
  message: string;
  expected?: unknown;
  maximum?: unknown;
  minimum?: unknown;
  values?: readonly unknown[];
  origin?: unknown;
}

const EXAMPLES = 3;
const DETAIL_LINES = 40;

const TYPE_NAMES: Record<string, string> = {
  array: "a list",
  object: "an object",
  string: "text",
  number: "a number",
  boolean: "true or false",
};

/** `["options", 0, "annotations"]` reads as `options[0].annotations`. */
export function issuePath(path: readonly PropertyKey[]): string {
  let out = "";
  for (const part of path) {
    if (typeof part === "number") out += `[${part}]`;
    else out += out ? `.${String(part)}` : String(part);
  }
  return out || "the artifact";
}

function describeIssue(issue: ArtifactIssue): string {
  const received = /received (\w+)/.exec(issue.message)?.[1];
  switch (issue.code) {
    case "invalid_type":
      if (received === "undefined") return "is missing";
      return `should be ${TYPE_NAMES[String(issue.expected)] ?? String(issue.expected)}${received ? `, not ${TYPE_NAMES[received] ?? received}` : ""}`;
    case "too_small":
      if (issue.origin === "string" && Number(issue.minimum) <= 1) return "is empty";
      return `is too short (at least ${String(issue.minimum)}${issue.origin === "array" ? " items" : ""})`;
    case "too_big":
      return `is too long (at most ${String(issue.maximum)}${issue.origin === "array" ? " items" : " characters"})`;
    case "invalid_value":
      return issue.values?.length ? `must be one of ${issue.values.map(String).join(", ")}` : issue.message;
    case "unrecognized_keys":
      return issue.message.toLowerCase();
    default:
      return issue.message.replace(/^Invalid input:?\s*/i, "is invalid: ").replace(/: $/, "");
  }
}

/**
 * A short, readable account of why an artifact failed validation: one summary
 * sentence with a few distinct examples, then one line per problem.
 */
export function summarizeArtifactIssues(issues: readonly ArtifactIssue[]): { summary: string; details: string[] } {
  const lines = issues.map((issue) => `${issuePath(issue.path)} ${describeIssue(issue)}`);
  // `options[0].x` and `options[3].x` are the same mistake; show different ones.
  const seen = new Set<string>();
  const examples: string[] = [];
  issues.forEach((issue, index) => {
    const shape = `${issuePath(issue.path).replace(/\[\d+\]/g, "[]")} ${describeIssue(issue)}`;
    if (seen.has(shape) || examples.length >= EXAMPLES) return;
    seen.add(shape);
    examples.push(lines[index]!);
  });
  const count = issues.length === 1 ? "1 problem" : `${issues.length} problems`;
  const summary = `The design agent's output didn't match the expected format: ${count}, e.g. ${examples.join("; ")}.`;
  const details = lines.slice(0, DETAIL_LINES);
  if (lines.length > DETAIL_LINES) details.push(`…and ${lines.length - DETAIL_LINES} more.`);
  return { summary, details };
}

/** The summary as the first paragraph and the per-problem lines under it, never zod's JSON. */
export function artifactValidationMessage(issues: readonly ArtifactIssue[]): string {
  const { summary, details } = summarizeArtifactIssues(issues);
  return `${summary}\n\n${details.map((line) => `- ${line}`).join("\n")}`;
}

const REPLY_LIMIT = 4000;

/**
 * The questions a design turn stopped on, or null when it produced an artifact.
 *
 * Two shapes count: a `{ questions: [...] }` output file, and no output file at
 * all with the agent's final reply, which becomes one free-text question. An
 * invalid questions file throws the same readable message as an artifact.
 */
export function parseHarnessQuestions(raw: unknown, reply: string | undefined): DesignQuestion[] | null {
  if (raw === undefined || raw === null) {
    const text = String(reply ?? "").trim();
    if (!text) return null;
    return [{ id: "reply", prompt: text.length > REPLY_LIMIT ? `${text.slice(0, REPLY_LIMIT)}…` : text }];
  }
  if (typeof raw !== "object" || Array.isArray(raw) || !("questions" in raw) || "body" in raw) return null;
  const parsed = DesignQuestionsOutputSchema.safeParse(raw);
  if (!parsed.success) throw new Error(artifactValidationMessage(parsed.error.issues as readonly ArtifactIssue[]));
  const ids = new Set<string>();
  return parsed.data.questions.map((question, ix) => {
    const id = ids.has(question.id) ? `${question.id}-${ix + 1}` : question.id;
    ids.add(id);
    return { ...question, id };
  });
}

/**
 * Parse a harness artifact. The platform attaches `grounding` itself after
 * validation, so an echoed copy is dropped instead of failing the run.
 */
export function parseHarnessArtifact(raw: unknown): DesignArtifact {
  const input = raw && typeof raw === "object" && !Array.isArray(raw)
    ? Object.fromEntries(Object.entries(raw).filter(([key]) => key !== "grounding"))
    : raw;
  const parsed = DesignArtifactSchema.safeParse(input);
  if (!parsed.success) throw new Error(artifactValidationMessage(parsed.error.issues as readonly ArtifactIssue[]));
  return parsed.data;
}
