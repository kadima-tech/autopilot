/**
 * Harness detection, on demand.
 *
 * The runtime probes for harnesses on registration and every 45s after that.
 * This script runs the exact same probes in-process so you can answer "what does
 * Autopilot see on this machine?" without a server, and debug PATH problems
 * where they actually occur.
 *
 *   pnpm harnesses            # table of everything in the catalogue
 *   pnpm harnesses --json     # machine-readable
 *   pnpm harnesses --debug    # every PATH candidate that was probed
 */
import { HARNESS_CATALOG, type DetectedHarness } from "@autopilot/contracts";
import { detectHarnesses } from "../src/harnesses";
import { detectOpenShell } from "../src/openshell";

const args = new Set(process.argv.slice(2));
const asJson = args.has("--json");
const debug = args.has("--debug");

const RESET = "\u001b[0m";
const DIM = "\u001b[2m";
const GREEN = "\u001b[32m";
const AMBER = "\u001b[33m";
const RED = "\u001b[31m";
const BOLD = "\u001b[1m";

function tone(status: DetectedHarness["status"]): string {
  if (status === "ready") return GREEN;
  if (status === "broken") return AMBER;
  return RED;
}

function pad(value: string, width: number): string {
  // eslint-disable-next-line no-control-regex
  const visible = value.replace(/\u001b\[[0-9;]*m/g, "");
  return value + " ".repeat(Math.max(0, width - visible.length));
}

const [harnesses, sandbox] = await Promise.all([detectHarnesses(true), detectOpenShell(true)]);

if (asJson) {
  console.log(JSON.stringify({ harnesses, sandbox }, null, 2));
  process.exit(0);
}

const present = harnesses.filter((h) => h.installed);
const ready = present.filter((h) => h.status === "ready");
const broken = present.filter((h) => h.status === "broken");

console.log(`${BOLD}Autopilot — harness detection${RESET}  ${DIM}${new Date().toISOString()}${RESET}`);
console.log(`${DIM}platform ${process.platform}/${process.arch} · PATH entries ${(process.env.PATH ?? "").split(":").length}${RESET}\n`);

const rows = present.length ? present : harnesses;
const nameWidth = Math.max(...rows.map((h) => h.name.length), 8) + 2;
const statusWidth = 9;

for (const harness of rows) {
  const version = harness.version ? `v${harness.version}` : "—";
  console.log(
    `${tone(harness.status)}●${RESET} ${pad(harness.name, nameWidth)}${pad(harness.status, statusWidth)}` +
      `${pad(version, 12)}${DIM}${harness.path ?? ""}${RESET}`,
  );
  if (harness.status === "broken") console.log(`  ${AMBER}↳ ${harness.detail}${RESET}`);
  if (debug && harness.others.length) {
    for (const other of harness.others) console.log(`  ${DIM}also on PATH: ${other}${RESET}`);
  }
  if (harness.status === "ready" && harness.adapter) {
    console.log(`  ${DIM}↳ adapter: ${harness.adapter}${RESET}`);
  } else if (harness.status === "ready") {
    console.log(`  ${DIM}↳ no adapter implemented yet${RESET}`);
  }
}

const missing = harnesses.filter((h) => !h.installed);
if (missing.length) {
  console.log(
    `\n${DIM}${missing.length} more supported but not installed: ${missing.map((h) => h.name).join(", ")}${RESET}`,
  );
  console.log(`${DIM}catalogue: ${HARNESS_CATALOG.map((spec) => spec.id).join(", ")}${RESET}`);
}

console.log(
  `\n${BOLD}${ready.length} ready${RESET}` +
    (broken.length ? ` · ${AMBER}${broken.length} broken${RESET}` : "") +
    ` · ${missing.length} missing`,
);
console.log(
  `${DIM}routing uses ready harnesses first; broken ones are reported, never routed to.${RESET}`,
);
console.log(
  `${tone(sandbox.status)}●${RESET} ${pad(sandbox.name, 16)}${pad(sandbox.status, 9)}` +
    `${DIM}${sandbox.version ? `v${sandbox.version}` : "—"}${sandbox.gateway ? ` · ${sandbox.gateway}` : ""}${RESET}`,
);
if (sandbox.status === "broken") console.log(`  ${AMBER}↳ ${sandbox.detail}${RESET}`);
