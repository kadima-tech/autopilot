/*
 * Fixtures generated from this package and consumed by `crates/contracts`.
 *
 * TypeScript stays the source until the API and the worker move to Rust; these
 * files are how the Rust port reads the same data and is held to the same
 * answers. `src/fixtures.test.ts` fails when one is stale.
 *
 *   pnpm --filter @autopilot/contracts fixtures
 */

import { writeFileSync } from "node:fs";
import path from "node:path";
import { z } from "zod";
import * as contracts from "../src/index";
import { HARNESS_DEFINITIONS } from "../src/harnesses";
import { renderConformance } from "./conformance";
import { renderPrompts } from "./prompts";
import { renderInvestigateVectors } from "./investigate-vectors";
import { renderPresentationVectors } from "./presentation-vectors";
import { renderMemoryContentVectors } from "./memory-content-vectors";
import { renderNoteTextVectors } from "./note-text-vectors";
import { renderWorkstreamAttentionVectors } from "./workstream-attention-vectors";
import { renderDiscoveryVectors } from "./discovery-vectors";

const FIXTURES = path.resolve(import.meta.dirname, "../../../crates/contracts/data/fixtures");

/** Values that are data rather than code: no function or zod schema anywhere inside. */
function isData(value: unknown): boolean {
  if (typeof value === "function" || value instanceof z.ZodType) return false;
  if (value instanceof Set) return [...value].every(isData);
  if (Array.isArray(value)) return value.every(isData);
  if (value && typeof value === "object") return Object.values(value).every(isData);
  return true;
}

/**
 * Every exported constant, by name. Rust embeds the long texts and tables from
 * here and declares the small ones itself; its test compares each one.
 * The harness definitions have their own file.
 */
function constants(): Record<string, unknown> {
  const skip = new Set(["HARNESS_DEFINITIONS", "HARNESS_CATALOG"]);
  return Object.fromEntries(
    Object.entries(contracts)
      .filter(([name, value]) => !skip.has(name) && /^[A-Z][A-Z0-9_]*$/.test(name) && isData(value))
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
  );
}

/** Sets travel as arrays (in insertion order); JSON.stringify would write `{}`. */
function asJson(_key: string, value: unknown): unknown {
  return value instanceof Set ? [...value] : value;
}

/** Every generated fixture: path and current contents. */
export function generatedFixtures(): Array<{ file: string; contents: string }> {
  return [
    { file: path.join(FIXTURES, "conformance.json"), contents: renderConformance() },
    // The harness declarations as data, so Rust embeds the same table.
    { file: path.join(FIXTURES, "harness-definitions.json"), contents: `${JSON.stringify(HARNESS_DEFINITIONS, null, 2)}\n` },
    { file: path.join(FIXTURES, "prompts.json"), contents: renderPrompts() },
    { file: path.join(FIXTURES, "constants.json"), contents: `${JSON.stringify(constants(), asJson, 2)}\n` },
    // Permission decisions, redaction and labels, with their answers.
    { file: path.join(FIXTURES, "investigate.json"), contents: renderInvestigateVectors() },
    // Workstream presentation: state, group, active, needs action, stopped banner.
    { file: path.join(FIXTURES, "presentation.json"), contents: renderPresentationVectors() },
    // The memory write-path boundary: what it keeps and what it refuses, and why.
    { file: path.join(FIXTURES, "memory-content.json"), contents: renderMemoryContentVectors() },
    // A project note's list excerpt and generated title.
    { file: path.join(FIXTURES, "note-text.json"), contents: renderNoteTextVectors() },
    // What the projector's attention items say about discovery and unpushed commits.
    { file: path.join(FIXTURES, "workstream-attention.json"), contents: renderWorkstreamAttentionVectors() },
    // Recording discovery: each refusal, and the record, message and approval it leaves.
    { file: path.join(FIXTURES, "discovery.json"), contents: renderDiscoveryVectors() },
  ];
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(import.meta.filename)) {
  for (const { file, contents } of generatedFixtures()) {
    writeFileSync(file, contents);
    console.log(`wrote ${path.relative(process.cwd(), file)}`);
  }
}
