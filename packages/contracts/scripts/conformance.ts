/*
 * The zod ↔ Rust conformance fixture.
 *
 * `crates/contracts` reimplements these schemas in Rust. This script walks
 * every exported zod schema (and every command and event payload), builds
 * valid inputs and targeted invalid ones from the schema's own definition, and
 * records exactly what zod answers: the normalised output, or every issue with
 * its code, path and message. The Rust test replays the same inputs and must
 * produce the same answers; `conformance.test.ts` fails when this file is stale.
 *
 *   pnpm --filter @autopilot/contracts fixtures   # rewrite every generated fixture
 */

import path from "node:path";
import { z } from "zod";
import * as contracts from "../src/index";

type Def = any;
type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

/** zod's answer for one input. */
export interface Verdict {
  ok: boolean;
  output?: Json;
  issues?: Array<{ code: string; path: Array<string | number>; message: string }>;
}

/**
 * One mutated input. `at` + `set`/`unset` patch the schema's `full` input; a
 * case without `at` carries its whole `input`. A passing patched case records
 * only the output at `at` (`outputAt`, or `outputUnset` when the key is gone):
 * every other field is the `full` case's output.
 */
export interface ConformanceCase extends Verdict {
  case: string;
  at?: Array<string | number>;
  set?: Json;
  unset?: true;
  input?: Json;
  outputAt?: Json;
  outputUnset?: true;
}

export interface ConformanceSchema {
  schema: string;
  minimal: { input: Json } & Verdict;
  full: { input: Json } & Verdict;
  cases: ConformanceCase[];
}

export const FIXTURE_PATH = path.resolve(import.meta.dirname, "../../../crates/contracts/data/fixtures/conformance.json");

/** Strings longer than this travel as `{ "$str": { … } }` so a 1 MB limit does not make a 1 MB fixture. */
const INLINE_STRING_MAX = 256;

/** Samples for the few regex-constrained strings; a new pattern must be added here. */
const REGEX_SAMPLES: Record<string, string> = {
  "/^data:image\\/(png|jpeg|webp);base64,[A-Za-z0-9+/=]+$/": "data:image/png;base64,iVBORw0KGgo=",
  "/^[A-Za-z_][A-Za-z0-9_-]*$/": "param_name",
  "/^[A-Za-z_][A-Za-z0-9_]*$/": "API_TOKEN",
  "/^(env:[A-Za-z_][A-Za-z0-9_]*|integration:[a-z0-9][a-z0-9_-]*:[A-Za-z_][A-Za-z0-9_]*)$/": "env:API_TOKEN",
  "/^[a-z0-9][a-z0-9._-]{0,79}$/": "deploy.preview",
  "/^[a-z0-9][a-z0-9._:-]{0,119}$/": "change_request:write",
  "/^[0-9a-f]{7,64}$/i": "abc1234",
  "/^[a-z0-9]+(?:[.-][a-z0-9]+)*$/": "autopilot.engineering",
  "/^[a-z0-9.-]+\\/[a-z0-9.-]+$/": "autopilot.engineering/view",
  "/^[a-z0-9][a-z0-9._-]{0,39}$/": "linear",
  "/^[a-z][a-z0-9]*(\\.[a-z0-9_]+)+$/": "design.requested",
  "/^[A-Za-z0-9.:-]+$/": "api.linear.app",
};

const def = (schema: z.ZodType): Def => (schema as any)._zod.def;

interface Unwrapped {
  schema: z.ZodType;
  optional: boolean;
  nullable: boolean;
  hasDefault: boolean;
}

/** Peel optional/nullable/default wrappers off a field schema. */
function unwrap(schema: z.ZodType): Unwrapped {
  let current = schema;
  const out: Unwrapped = { schema, optional: false, nullable: false, hasDefault: false };
  for (;;) {
    const d = def(current);
    if (d.type === "optional") out.optional = true;
    else if (d.type === "nullable") out.nullable = true;
    else if (d.type === "default") out.hasDefault = true;
    else break;
    current = d.innerType;
  }
  out.schema = current;
  return out;
}

function checks(schema: z.ZodType): Def[] {
  return (def(schema).checks ?? []).map((check: any) => check._zod.def);
}

function check(schema: z.ZodType, name: string, format?: string): Def | undefined {
  return checks(schema).find((entry) => entry.check === name && (format === undefined || entry.format === format));
}

function hasOverwrite(schema: z.ZodType, needle: string): boolean {
  return checks(schema).some((entry) => entry.check === "overwrite" && String(entry.tx).includes(needle));
}

/* ------------------------------------------------------------------ */
/* Valid samples                                                       */
/* ------------------------------------------------------------------ */

function sampleString(schema: z.ZodType, full: boolean): string {
  const min = check(schema, "min_length")?.minimum ?? 0;
  const max = check(schema, "max_length")?.maximum ?? Infinity;
  const regex = check(schema, "string_format", "regex");
  const prefix = check(schema, "string_format", "starts_with")?.prefix as string | undefined;
  let value: string;
  if (regex) {
    const key = String(regex.pattern);
    if (!(key in REGEX_SAMPLES)) throw new Error(`no conformance sample for regex ${key}`);
    value = REGEX_SAMPLES[key]!;
  } else {
    value = (prefix ?? "") + "sample";
    while (value.length < min) value += "x";
    if (value.length > max) value = value.slice(0, Math.max(min, Math.min(max, value.length)));
  }
  if (full) {
    if (hasOverwrite(schema, "toLowerCase") && (!regex || String(regex.pattern).endsWith("i"))) value = value.toUpperCase();
    if (hasOverwrite(schema, "trim")) value = `  ${value} `;
  }
  return value;
}

function sampleNumber(schema: z.ZodType): number {
  const int = Boolean(check(schema, "number_format"));
  let low = -Infinity;
  let high = Infinity;
  for (const entry of checks(schema)) {
    if (entry.check === "greater_than") low = Math.max(low, entry.inclusive ? entry.value : entry.value + (int ? 1 : 0.5));
    if (entry.check === "less_than") high = Math.min(high, entry.inclusive ? entry.value : entry.value - (int ? 1 : 0.5));
  }
  if (int) {
    const candidate = Number.isFinite(low) ? low : 3;
    return Math.min(candidate, Number.isFinite(high) ? high : candidate);
  }
  const candidate = Number.isFinite(low) ? low + (Number.isFinite(high) ? (high - low) / 2 : 0.5) : 2.5;
  return Math.min(candidate, Number.isFinite(high) ? high : candidate);
}

function sample(schema: z.ZodType, full: boolean, depth = 0): Json {
  const d = def(schema);
  switch (d.type) {
    case "string":
      return sampleString(schema, full);
    case "number":
      return sampleNumber(schema);
    case "boolean":
      return full;
    case "unknown":
    case "any":
      return full ? { note: "free-form" } : "value";
    case "literal":
      return d.values[0];
    case "enum":
      return Object.values(d.entries)[full ? Object.values(d.entries).length - 1 : 0] as Json;
    case "array": {
      const min = check(schema, "min_length")?.minimum ?? 0;
      const max = check(schema, "max_length")?.maximum ?? Infinity;
      const count = Math.min(Math.max(min, full ? 2 : min), max);
      return Array.from({ length: count }, () => sample(d.element, full, depth + 1));
    }
    case "record": {
      // A record's keys can have their own schema (a contribution reference).
      const key = def(d.keyType).type === "string" ? sampleString(d.keyType, false) : "first";
      return full ? { [key]: sample(d.valueType, true, depth + 1) } : {};
    }
    case "object": {
      const out: Record<string, Json> = {};
      for (const [key, field] of Object.entries(d.shape as Record<string, z.ZodType>)) {
        const info = unwrap(field);
        if (!full && (info.optional || info.hasDefault)) continue;
        out[key] = sample(info.schema, full, depth + 1);
      }
      return out;
    }
    case "union":
      return sample(d.options[full ? d.options.length - 1 : 0], full, depth + 1);
    case "optional":
    case "nullable":
    case "default":
      return sample(d.innerType, full, depth);
    default:
      throw new Error(`conformance: unsupported zod type ${d.type}`);
  }
}

/* ------------------------------------------------------------------ */
/* Mutations                                                           */
/* ------------------------------------------------------------------ */

interface Mutation {
  name: string;
  value: Json | undefined;
}

function wrongType(schema: z.ZodType): Json {
  switch (def(schema).type) {
    case "string":
      return 42;
    case "number":
      return "1";
    case "boolean":
      return "true";
    case "array":
      return "not-a-list";
    case "object":
    case "record":
      return ["not", "an", "object"];
    default:
      return 42;
  }
}

function leafMutations(schema: z.ZodType): Mutation[] {
  const d = def(schema);
  const out: Mutation[] = [{ name: "null", value: null }];
  if (d.type !== "unknown" && d.type !== "any") out.push({ name: "wrong-type", value: wrongType(schema) });
  switch (d.type) {
    case "string": {
      const min = check(schema, "min_length")?.minimum ?? 0;
      const max = check(schema, "max_length")?.maximum;
      const trims = hasOverwrite(schema, "trim");
      if (min > 0) out.push({ name: "too-short", value: "x".repeat(min - 1) });
      if (min > 0 && trims) out.push({ name: "blank", value: "   " });
      if (max !== undefined) {
        out.push({ name: "too-long", value: "y".repeat(max + 1) });
        out.push({ name: "at-max", value: "y".repeat(max) });
        if (trims) out.push({ name: "at-max-padded", value: `  ${"y".repeat(max)}  ` });
        out.push({ name: "utf16-over", value: "😀".repeat(Math.floor(max / 2) + 1) });
      }
      if (check(schema, "string_format", "regex")) out.push({ name: "regex-miss", value: "!! no match !!" });
      if (check(schema, "string_format", "starts_with")) out.push({ name: "prefix-miss", value: "zzz" });
      break;
    }
    case "number": {
      const int = Boolean(check(schema, "number_format"));
      if (int) out.push({ name: "fraction", value: 1.5 });
      for (const entry of checks(schema)) {
        if (entry.check === "greater_than") out.push({ name: `below-${entry.value}`, value: entry.inclusive ? entry.value - 1 : entry.value });
        if (entry.check === "less_than") out.push({ name: `above-${entry.value}`, value: entry.inclusive ? entry.value + 1 : entry.value });
      }
      if (int) out.push({ name: "unsafe-int", value: 2 ** 60 });
      break;
    }
    case "enum":
      out.push({ name: "bad-option", value: "__not_an_option__" });
      break;
    case "literal":
      out.push({ name: "bad-literal", value: typeof d.values[0] === "boolean" ? !d.values[0] : "__other__" });
      break;
    case "array": {
      const min = check(schema, "min_length")?.minimum ?? 0;
      const max = check(schema, "max_length")?.maximum;
      const item = sample(d.element, false);
      if (min > 0) out.push({ name: "too-few", value: Array.from({ length: min - 1 }, () => item) });
      if (max !== undefined && max <= 600) {
        out.push({ name: "too-many", value: Array.from({ length: max + 1 }, () => item) });
        out.push({ name: "too-many-bad-items", value: Array.from({ length: max + 1 }, () => wrongType(unwrap(d.element).schema)) });
      }
      out.push({ name: "bad-item", value: [wrongType(unwrap(d.element).schema)] });
      break;
    }
    case "record":
      if (def(unwrap(d.valueType).schema).type !== "unknown") out.push({ name: "bad-value", value: { key: wrongType(unwrap(d.valueType).schema) } });
      break;
  }
  return out;
}

function setPath(target: Json, pathParts: Array<string | number>, value: Json | undefined): Json {
  const clone = structuredClone(target) as any;
  let cursor = clone;
  for (const part of pathParts.slice(0, -1)) cursor = cursor[part];
  const last = pathParts[pathParts.length - 1]!;
  if (value === undefined) delete cursor[last];
  else cursor[last] = value;
  return clone;
}

/** Every (path, mutation) for an object's fields, one level into nested objects and the first array element. */
function fieldMutations(schema: z.ZodType, base: Json, prefix: Array<string | number> = [], depth = 0): Array<{ path: Array<string | number>; mutation: Mutation }> {
  const out: Array<{ path: Array<string | number>; mutation: Mutation }> = [];
  const d = def(schema);
  if (d.type !== "object") return out;
  for (const [key, field] of Object.entries(d.shape as Record<string, z.ZodType>)) {
    const fieldPath = [...prefix, key];
    const info = unwrap(field);
    out.push({ path: fieldPath, mutation: { name: "missing", value: undefined } });
    for (const mutation of leafMutations(info.schema)) out.push({ path: fieldPath, mutation });
    if (depth >= 1) continue;
    const inner = def(info.schema);
    const current = (base as any)?.[key];
    if (inner.type === "object" && current && typeof current === "object") {
      out.push(...fieldMutations(info.schema, base, fieldPath, depth + 1));
    } else if (inner.type === "array" && Array.isArray(current) && current.length > 0 && def(unwrap(inner.element).schema).type === "object") {
      out.push(...fieldMutations(unwrap(inner.element).schema, base, [...fieldPath, 0], depth + 1));
    }
  }
  return out;
}

/* ------------------------------------------------------------------ */
/* Encoding                                                            */
/* ------------------------------------------------------------------ */

function encode(value: Json): Json {
  if (typeof value === "string" && value.length > INLINE_STRING_MAX) {
    // Run-length form: the fixtures only build long strings from one short
    // repeated unit plus whitespace padding.
    const lead = /^\s*/.exec(value)![0];
    const trail = /\s*$/.exec(value.slice(lead.length))![0];
    const body = value.slice(lead.length, value.length - trail.length);
    for (const width of [1, 2, 3, 4]) {
      const unit = body.slice(0, width);
      if (unit && body.length % width === 0 && unit.repeat(body.length / width) === body) {
        return { $str: { lead, unit, count: body.length / width, trail } };
      }
    }
    return value;
  }
  if (Array.isArray(value)) {
    if (value.length > 8 && value.every((item) => JSON.stringify(item) === JSON.stringify(value[0]))) {
      return { $list: { item: encode(value[0]!), count: value.length } };
    }
    return value.map(encode);
  }
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, encode(item)]));
  return value;
}

/* ------------------------------------------------------------------ */
/* Cases                                                               */
/* ------------------------------------------------------------------ */

function verdict(schema: z.ZodType, input: Json | undefined): Verdict {
  const result = schema.safeParse(input);
  if (result.success) return { ok: true, output: result.data as Json };
  return {
    ok: false,
    issues: result.error.issues.map((issue) => ({
      code: issue.code,
      path: issue.path.map((part) => (typeof part === "number" ? part : String(part))),
      message: issue.message,
    })),
  };
}

function getPath(value: Json | undefined, at: Array<string | number>): { found: boolean; value?: Json } {
  let cursor: any = value;
  for (const part of at) {
    if (cursor === null || typeof cursor !== "object" || !(part in cursor)) return { found: false };
    cursor = cursor[part];
  }
  return { found: true, value: cursor };
}

function wholeCase(label: string, schema: z.ZodType, input: Json | undefined): ConformanceCase {
  const result = verdict(schema, input);
  return { case: label, input: encode(input === undefined ? null : input), ...encodeVerdict(result) };
}

function patchCase(label: string, schema: z.ZodType, full: Json, at: Array<string | number>, value: Json | undefined): ConformanceCase {
  const result = verdict(schema, setPath(full, at, value));
  const patch: ConformanceCase = { case: label, at, ...(value === undefined ? { unset: true as const } : { set: encode(value) }), ok: result.ok };
  if (!result.ok) return { ...patch, issues: result.issues };
  // When the full input itself fails there is no full output to patch, so the whole output is kept.
  if (!verdict(schema, full).ok) return { ...patch, output: encode(result.output!) };
  // A passing patch: only the patched field's output differs from the full case.
  const atOutput = getPath(result.output, at.filter((part, index) => index < at.length));
  return atOutput.found ? { ...patch, outputAt: encode(atOutput.value!) } : { ...patch, outputUnset: true };
}

function encodeVerdict(result: Verdict): Verdict {
  return result.ok ? { ok: true, output: encode(result.output!) } : result;
}

function casesFor(name: string, schema: z.ZodType): ConformanceSchema {
  const minimal = sample(schema, false);
  const full = sample(schema, true);
  const cases: ConformanceCase[] = [wholeCase("root-null", schema, null), wholeCase("root-array", schema, [])];
  const d = def(schema);
  if (d.type === "object") {
    cases.push(wholeCase("empty-object", schema, {}));
    cases.push(wholeCase("unknown-keys", schema, { ...(full as object), __unknown__: 1 }));
    for (const { path: at, mutation } of fieldMutations(schema, full)) {
      cases.push(patchCase(`${at.join(".")}:${mutation.name}`, schema, full, at, mutation.value));
    }
  } else if (d.type === "union") {
    d.options.forEach((option: z.ZodType, index: number) => {
      const value = sample(option, true) as Record<string, Json>;
      cases.push(wholeCase(`option-${index}`, schema, value));
      const discriminator = d.discriminator as string | undefined;
      if (!discriminator) return;
      cases.push(wholeCase(`option-${index}:bad-discriminator`, schema, { ...value, [discriminator]: "__nope__" }));
      for (const { path: at, mutation } of fieldMutations(option, value)) {
        if (at[0] === discriminator) continue;
        cases.push(wholeCase(`option-${index}.${at.join(".")}:${mutation.name}`, schema, setPath(value, at, mutation.value)));
      }
    });
  } else {
    for (const mutation of leafMutations(schema)) cases.push(wholeCase(mutation.name, schema, mutation.value));
  }
  return {
    schema: name,
    minimal: { input: encode(minimal), ...encodeVerdict(verdict(schema, minimal)) },
    full: { input: encode(full), ...encodeVerdict(verdict(schema, full)) },
    cases,
  };
}

export function buildConformance(): ConformanceSchema[] {
  const named: Array<[string, z.ZodType]> = [];
  for (const [key, value] of Object.entries(contracts).sort(([a], [b]) => a.localeCompare(b))) {
    if (value instanceof z.ZodType) named.push([`schema:${key}`, value]);
  }
  for (const [type, schema] of Object.entries(contracts.CommandPayloads)) named.push([`command:${type}`, schema as z.ZodType]);
  for (const [type, schema] of Object.entries(contracts.EventPayloads)) named.push([`event:${type}`, schema as z.ZodType]);
  return named.map(([name, schema]) => casesFor(name, schema));
}

/** One schema per line: compact, and a change to one schema is a one-line diff. */
export function renderConformance(): string {
  return `[\n${buildConformance().map((entry) => JSON.stringify(entry)).join(",\n")}\n]\n`;
}
