#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { relative } from "node:path";

const SELF = "scripts/check-architecture.mjs";

const LAYERS = {
  "contracts-derive": { crates: ["autopilot-contracts-derive"], uses: [] },
  contracts: { crates: ["autopilot-contracts"], uses: ["contracts-derive"] },
  platform: { crates: ["autopilot-platform"], uses: ["contracts"] },
  "plugin-sdk": { crates: ["autopilot-plugin-sdk"], uses: [] },
  "plugin-runner": { crates: ["autopilot-plugin-runner"], uses: ["contracts"] },
  server: { crates: ["autopilot-server"], uses: ["contracts", "platform"] },
  "worker-kit": { crates: ["autopilot-worker-kit"], uses: ["contracts", "platform"] },
  "worker-harness": {
    crates: [
      "autopilot-worker-harness-antigravity",
      "autopilot-worker-harness-claude",
      "autopilot-worker-harness-codex",
      "autopilot-worker-harness-dsh",
      "autopilot-worker-harness-grok",
      "autopilot-worker-harness-opencode",
    ],
    uses: ["contracts", "platform", "worker-kit"],
  },
  worker: { crates: ["autopilot-worker"], uses: ["contracts", "platform", "worker-kit", "worker-harness"] },
  "native-shared": { crates: ["autopilot-shared"], uses: ["contracts", "platform"] },
  "native-ui": { crates: ["autopilot-ui"], uses: ["contracts", "native-shared"] },
  "native-voice": { crates: ["autopilot-voice"], uses: ["contracts", "native-shared"] },
  "native-chat": { crates: ["autopilot-chat"], uses: ["contracts", "native-shared", "native-ui"] },
  "native-plugin-host": { crates: ["autopilot-plugin"], uses: ["contracts", "native-shared", "native-ui", "native-chat"] },
  "native-kit": {
    crates: ["autopilot-kit"],
    uses: ["contracts", "native-shared", "native-ui", "native-chat", "native-plugin-host"],
  },
  "native-plugins": {
    crates: [
      "autopilot-plugin-canvas",
      "autopilot-plugin-design",
      "autopilot-plugin-engineering",
      "autopilot-plugin-formal-verification",
      "autopilot-plugin-github",
      "autopilot-plugin-linear",
      "autopilot-plugin-planning",
      "autopilot-plugin-projects",
      "autopilot-plugin-settings",
      "autopilot-plugin-workflow",
      "autopilot-plugin-workspace",
    ],
    uses: ["contracts", "native-shared", "native-ui", "native-chat", "native-plugin-host", "native-kit"],
  },
  "native-app": {
    crates: ["autopilot-engineering"],
    uses: [
      "contracts",
      "native-shared",
      "native-ui",
      "native-voice",
      "native-chat",
      "native-plugin-host",
      "native-kit",
      "native-plugins",
    ],
  },
};

const EXCEPTIONS = [];

const metadata = JSON.parse(
  execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { encoding: "utf8", maxBuffer: 64 << 20 }),
);
const members = new Set(metadata.workspace_members);
const packages = metadata.packages.filter((pkg) => members.has(pkg.id));
const names = new Set(packages.map((pkg) => pkg.name));
const manifest = (pkg) => relative(metadata.workspace_root, pkg.manifest_path);

const layerOf = new Map();
const problems = [];
for (const [layer, { crates, uses }] of Object.entries(LAYERS)) {
  for (const used of uses) {
    if (!LAYERS[used]) problems.push(`layer ${layer} uses unknown layer ${used}: fix its "uses" list in ${SELF}.`);
  }
  for (const crate of crates) {
    if (layerOf.has(crate)) problems.push(`${crate} is in layers ${layerOf.get(crate)} and ${layer}: keep it in one in ${SELF}.`);
    layerOf.set(crate, layer);
    if (!names.has(crate)) problems.push(`${crate} (layer ${layer}) is not a workspace member: remove it from LAYERS in ${SELF}.`);
  }
}

const usedExceptions = new Set();
for (const pkg of packages) {
  if (!/^\[lints\][ \t]*\r?\n(?:(?!\[)[^\n]*\n)*?[ \t]*workspace[ \t]*=[ \t]*true\b/m.test(readFileSync(pkg.manifest_path, "utf8"))) {
    problems.push(`${manifest(pkg)}: ${pkg.name} does not take the workspace lints: add a "[lints]" table with "workspace = true".`);
  }
  const layer = layerOf.get(pkg.name);
  if (!layer) {
    problems.push(`${manifest(pkg)}: ${pkg.name} has no layer: add it to a layer in LAYERS in ${SELF}, and to "Architecture checks" in AGENTS.md if it starts a new layer.`);
    continue;
  }
  const deps = new Set(pkg.dependencies.filter((dep) => names.has(dep.name)).map((dep) => dep.name));
  for (const dep of deps) {
    const target = layerOf.get(dep);
    if (!target || LAYERS[layer].uses.includes(target)) continue;
    const exception = EXCEPTIONS.findIndex((entry) => entry.from === pkg.name && entry.to === dep);
    if (exception >= 0) {
      usedExceptions.add(exception);
      continue;
    }
    const allowed = LAYERS[layer].uses.join(", ") || "no workspace crate";
    problems.push(
      `${manifest(pkg)}: ${pkg.name} (layer ${layer}) depends on ${dep} (layer ${target}); ${layer} may use ${allowed}. Move the shared code into a layer ${layer} may use, or depend the other way round.`,
    );
  }
}

EXCEPTIONS.forEach((entry, index) => {
  if (usedExceptions.has(index)) console.warn(`exception: ${entry.from} -> ${entry.to}: ${entry.why}`);
  else problems.push(`exception ${entry.from} -> ${entry.to} no longer matches an edge: delete it from EXCEPTIONS in ${SELF}.`);
});

if (problems.length) {
  console.error(problems.join("\n"));
  console.error(`\n${problems.length} architecture problem(s). See "Architecture checks" in AGENTS.md.`);
  process.exit(1);
}
console.log(`architecture: ${packages.length} crates in ${Object.keys(LAYERS).length} layers, ${EXCEPTIONS.length} exception(s)`);
