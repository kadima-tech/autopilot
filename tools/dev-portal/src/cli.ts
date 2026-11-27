/**
 * `pnpm docs:generate` writes the generated portal pages and regions;
 * `pnpm docs:check` fails when they are stale or any check finds a problem.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { generate, staleFiles } from "./generate";
import { formatProblem } from "./problem";
import { abs } from "./repo";

const mode = process.argv[2];
if (mode !== "generate" && mode !== "check") {
  console.error("usage: cli.ts generate|check");
  process.exit(2);
}

const generation = generate();
const stale = staleFiles(generation);
if (mode === "generate") {
  for (const file of stale) {
    mkdirSync(path.dirname(abs(file)), { recursive: true });
    writeFileSync(abs(file), generation.files.get(file)!);
    console.log(`wrote ${file}`);
  }
  if (stale.length === 0) console.log("generated docs are up to date");
}

const problems = [...generation.problems];
if (mode === "check") {
  for (const file of stale) problems.push({ file, message: "Out of date with the code. Run `pnpm docs:generate` and commit the result.", check: "freshness" });
}
const actionable = mode === "generate" ? problems.filter((problem) => problem.check !== "freshness") : problems;
if (actionable.length > 0) {
  console.error(`\n${actionable.length} documentation problem${actionable.length === 1 ? "" : "s"}:\n`);
  for (const problem of actionable) console.error(`  [${problem.check ?? "docs"}] ${formatProblem(problem)}`);
  process.exit(1);
}
if (mode === "check") console.log(`docs are up to date: ${generation.files.size} generated files, every check passed`);
