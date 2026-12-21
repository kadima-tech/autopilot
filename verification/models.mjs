#!/usr/bin/env node
import { execFileSync, spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const { models } = JSON.parse(readFileSync(join(root, "verification/models.json"), "utf8"));
const [mode, ...ids] = process.argv.slice(2);

function chosen() {
  const unknown = ids.filter((id) => !models.some((model) => model.id === id));
  if (unknown.length) throw new Error(`no model ${unknown.join(", ")} in verification/models.json`);
  return models.filter((model) => !ids.length || ids.includes(model.id));
}

function checksOf(model) {
  return execFileSync("sh", ["-c", `${model.check} --list`], { cwd: root, encoding: "utf8" })
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const [name, expected] = line.split(" ");
      return { name, expected };
    });
}

function shards(model) {
  const checks = checksOf(model);
  const exhaustive = checks.filter((check) => check.expected === "pass");
  const mutants = checks.filter((check) => check.expected !== "pass");
  const shard = (label, list) => ({ model: model.id, label: `${model.id}: ${label}`, check: model.check, names: list.map((check) => check.name).join(" ") });
  return [
    ...exhaustive.map((check) => shard(check.name, [check])),
    ...(mutants.length ? [shard(`${mutants.length} broken variants`, mutants)] : []),
  ];
}

if (mode === "matrix") {
  process.stdout.write(JSON.stringify({ include: chosen().flatMap(shards) }));
} else if (mode === "check") {
  let failed = 0;
  for (const model of chosen()) {
    console.log(`== ${model.id} (${model.check})`);
    const run = spawnSync("sh", ["-c", model.check], { cwd: root, stdio: "inherit" });
    if (run.status !== 0) failed = Math.max(failed, run.status ?? 2);
  }
  process.exit(failed);
} else {
  console.error("usage: node verification/models.mjs check [model-id...] | matrix [model-id...]");
  process.exit(2);
}
