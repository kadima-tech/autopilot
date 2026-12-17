#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

const RULES = [
  { pattern: /\bport(?:ed)? (?:of|from)\b/i, why: "porting history" },
  { pattern: /\bported\b/i, why: "porting history" },
  { pattern: /\bTypeScript\b/, why: "the former TypeScript implementation", only: /\.rs$/ },
  { pattern: /\b(?:PR|pull request|issue) #\d+/i, why: "a ticket or pull request number" },
  { pattern: /\bGH-\d+\b/, why: "a ticket or pull request number" },
  { pattern: /(?:^|[\s(])#\d{2,5}(?![\w-])/, why: "a ticket or pull request number" },
  { pattern: /\b(?:TODO|FIXME|XXX|HACK)\b/, why: "a to-do marker; file the work or do it" },
];

const PLAIN = /^\/\/(?![\/!])/;
const CODE = /^\/\/\s*(?:(?:let|fn|use|pub|impl|struct|enum|match|return|const|import|export|await|if|for|while)\b.*[;{}(]\s*$|[\w.:]+\(.*\);\s*$|[}\])];?\s*$)/;

const files = execFileSync("git", ["ls-files", "-z", "*.rs", "*.ts", "*.tsx", "*.mjs"], { encoding: "utf8" })
  .split("\0")
  .filter((file) => file && !file.includes("/fixtures/") && file !== "scripts/check-comments.mjs");

function comment(line) {
  const trimmed = line.trimStart();
  if (/^(?:\/\/|\/\*|\*)/.test(trimmed)) return trimmed;
  const trailing = line.search(/(?<![:"'`\\])\s\/\/\s/);
  return trailing < 0 ? null : line.slice(trailing);
}

const problems = [];
for (const file of files) {
  let text;
  try {
    text = readFileSync(file, "utf8");
  } catch {
    continue;
  }
  const lines = text.split("\n");
  let run = 0;
  lines.forEach((line, index) => {
    const trimmed = line.trimStart();
    run = PLAIN.test(trimmed) ? run + 1 : 0;
    if (run === 2) problems.push(`${file}:${index}: a plain comment longer than one line: ${lines[index - 1].trim()}`);
    if (PLAIN.test(trimmed) && CODE.test(trimmed)) problems.push(`${file}:${index + 1}: commented-out code: ${trimmed}`);
    const found = comment(line);
    if (!found) return;
    for (const rule of RULES) {
      if (rule.only && !rule.only.test(file)) continue;
      if (rule.pattern.test(found)) problems.push(`${file}:${index + 1}: ${rule.why}: ${found.trim()}`);
    }
  });
}

if (problems.length) {
  console.error(problems.join("\n"));
  console.error(`\n${problems.length} comment problem(s). Delete the comment, or keep one line with the fact the code cannot show. See "Comments" in AGENTS.md.`);
  process.exit(1);
}
console.log(`comments: ${files.length} files checked`);
