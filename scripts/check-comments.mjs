#!/usr/bin/env node
// Fails on comments that narrate history; git keeps the history. See "Comments" in AGENTS.md.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

const RULES = [
  { pattern: /\bport(?:ed)? (?:of|from)\b/i, why: "porting history" },
  { pattern: /\bported\b/i, why: "porting history" },
  { pattern: /\bTypeScript\b/, why: "the former TypeScript implementation", only: /\.rs$/ },
  { pattern: /\b(?:PR|pull request|issue) #\d+/i, why: "a ticket or pull request number" },
  { pattern: /\bGH-\d+\b/, why: "a ticket or pull request number" },
  { pattern: /(?:^|[\s(])#\d{2,5}(?![\w-])/, why: "a ticket or pull request number" },
];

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
  text.split("\n").forEach((line, index) => {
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
  console.error(`\n${problems.length} comment(s) narrate history. Delete them, or keep only the fact the code cannot show.`);
  process.exit(1);
}
console.log(`comments: ${files.length} files checked`);
