import assert from "node:assert/strict";
import { test } from "node:test";
import { DesignArtifactSchema } from "@autopilot/contracts";
import {
  artifactValidationMessage,
  issuePath,
  parseHarnessArtifact,
  summarizeArtifactIssues,
  type ArtifactIssue,
} from "./design-artifact-errors";

function issuesOf(input: unknown): ArtifactIssue[] {
  const parsed = DesignArtifactSchema.safeParse(input);
  assert.equal(parsed.success, false);
  return parsed.error!.issues as ArtifactIssue[];
}

const option = (id: string) => ({ id, name: id, summary: "s", html: "<p>x</p>", annotations: { spec: "x", acceptance: ["y"] } });

test("issue paths read like property access", () => {
  assert.equal(issuePath(["options", 0, "annotations"]), "options[0].annotations");
  assert.equal(issuePath(["grounding", "screens", 2, "url"]), "grounding.screens[2].url");
  assert.equal(issuePath([]), "the artifact");
});

test("a malformed artifact becomes one readable sentence with distinct examples", () => {
  const issues = issuesOf({
    kind: "directions",
    format: "markdown",
    title: "Designs",
    body: "x",
    options: [option("a"), option("b"), option("c"), option("d")],
    annotations: { spec: "x" },
  });
  const { summary, details } = summarizeArtifactIssues(issues);
  assert.equal(details.length, 5);
  assert.match(summary, /^The design agent's output didn't match the expected format: 5 problems, e.g\. /);
  assert.match(summary, /options\[0\]\.annotations should be a list, not an object/);
  // The other options repeat the same mistake, so they are not offered as further examples.
  assert.doesNotMatch(summary, /options\[1\]/);
  assert.match(summary, /(^|; )annotations should be a list/);
  assert.doesNotMatch(summary, /[{}"]/);
});

test("missing fields, empty strings and enum values are named plainly", () => {
  const issues = issuesOf({
    kind: "nope",
    format: "markdown",
    title: "",
    directions: [{ id: "a", name: "A", summary: "s", tradeoffs: [] }],
  });
  const lines = summarizeArtifactIssues(issues).details;
  assert.ok(lines.includes("body is missing"), lines.join("\n"));
  assert.ok(lines.includes("title is empty"), lines.join("\n"));
  assert.ok(lines.includes("directions[0].bestFor is missing"), lines.join("\n"));
  assert.ok(lines.some((line) => line.startsWith("kind must be one of brief, ")), lines.join("\n"));
});

test("the message never carries zod's JSON and caps the detail list", () => {
  const many = Array.from({ length: 60 }, (_, index): ArtifactIssue => ({
    code: "invalid_type",
    expected: "array",
    path: ["options", index, "annotations"],
    message: "Invalid input: expected array, received object",
  }));
  const message = artifactValidationMessage(many);
  const [summary, detail] = message.split("\n\n");
  assert.match(summary!, /60 problems, e\.g\. options\[0\]\.annotations should be a list, not an object\.$/);
  assert.equal(detail!.split("\n").length, 41);
  assert.match(detail!, /…and 20 more\.$/);
  assert.doesNotMatch(message, /"code"|invalid_type|\{/);
});

test("an echoed grounding block is dropped because the platform attaches its own", () => {
  const artifact = parseHarnessArtifact({
    kind: "brief",
    format: "markdown",
    title: "Brief",
    body: "Problem",
    grounding: { status: "captured", screens: [{ name: "Home", route: "/" }], components: ["Button"] },
  });
  assert.equal(artifact.grounding, undefined);
  assert.equal(artifact.title, "Brief");
});

test("an invalid harness artifact throws the readable message", () => {
  assert.throws(
    () => parseHarnessArtifact({ kind: "brief", format: "markdown", title: "Brief" }),
    (err: Error) => err.message.startsWith("The design agent's output didn't match the expected format: 1 problem, e.g. body is missing.") && !err.message.includes("{"),
  );
});
