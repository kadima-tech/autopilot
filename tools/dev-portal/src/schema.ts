/**
 * JSON Schema (from zod's `z.toJSONSchema`, or an MCP tool's `inputSchema`)
 * turned into the rows of a field table.
 */
import { z } from "zod";

export type JsonSchema = Record<string, any>;

export function toJsonSchema(schema: z.ZodType): JsonSchema {
  return z.toJSONSchema(schema, { io: "input", unrepresentable: "any" }) as JsonSchema;
}

function range(min: unknown, max: unknown, unit: string): string {
  const hasMin = typeof min === "number" && min > 0;
  const hasMax = typeof max === "number" && max < Number.MAX_SAFE_INTEGER;
  if (hasMin && hasMax) return min === max ? `exactly ${min} ${unit}` : `${min}–${max} ${unit}`;
  if (hasMax) return `at most ${max} ${unit}`;
  if (hasMin) return min === 1 ? "not empty" : `at least ${min} ${unit}`;
  return "";
}

/** A short type name for a schema: `string`, `"low" \| "high"`, `array of string`, `object`. */
export function typeName(schema: JsonSchema | undefined): string {
  if (!schema || Object.keys(schema).length === 0) return "any";
  if (schema.const !== undefined) return JSON.stringify(schema.const);
  if (Array.isArray(schema.enum)) return schema.enum.map((value: unknown) => JSON.stringify(value)).join(" | ");
  const union = schema.anyOf ?? schema.oneOf;
  if (Array.isArray(union)) {
    return [...new Set(union.map((member: JsonSchema) => typeName(member)))].join(" | ");
  }
  if (Array.isArray(schema.type)) return schema.type.join(" | ");
  if (schema.type === "array") return `array of ${typeName(schema.items)}`;
  if (schema.type === "object" && !schema.properties && schema.additionalProperties) {
    return `map of ${typeName(schema.additionalProperties === true ? {} : schema.additionalProperties)}`;
  }
  return String(schema.type ?? "any");
}

/** Length, size and value limits, in words. */
export function limits(schema: JsonSchema | undefined): string {
  if (!schema) return "";
  const parts: string[] = [];
  if (schema.type === "string") {
    const text = range(schema.minLength, schema.maxLength, "characters");
    if (text) parts.push(text);
    if (schema.pattern) parts.push(`matches \`${schema.pattern}\``);
    if (schema.format) parts.push(String(schema.format));
  }
  if (schema.type === "number" || schema.type === "integer") {
    const hasMin = typeof schema.minimum === "number";
    const hasMax = typeof schema.maximum === "number" && schema.maximum < Number.MAX_SAFE_INTEGER;
    if (hasMin && hasMax) parts.push(`${schema.minimum}–${schema.maximum}`);
    else if (hasMin) parts.push(`at least ${schema.minimum}`);
    else if (hasMax) parts.push(`at most ${schema.maximum}`);
  }
  if (schema.type === "array") {
    const text = range(schema.minItems, schema.maxItems, "items");
    if (text) parts.push(text);
  }
  return parts.join(", ");
}

export interface FieldRow {
  name: string;
  type: string;
  required: boolean;
  default: string;
  description: string;
}

function objectMembers(schema: JsonSchema): JsonSchema | null {
  if (schema.type === "object" && schema.properties) return schema;
  const union = schema.anyOf ?? schema.oneOf;
  if (Array.isArray(union)) {
    const objects = union.filter((member: JsonSchema) => member.type === "object" && member.properties);
    if (objects.length === 1) return objects[0]!;
  }
  return null;
}

/**
 * One row per field, nested objects (and arrays of objects) flattened as
 * `parent.child` / `parent[].child` down to `depth` levels.
 */
export function fieldRows(
  schema: JsonSchema,
  docs: Map<string, string> = new Map(),
  depth = 2,
  prefix = "",
): FieldRow[] {
  const object = objectMembers(schema);
  if (!object) return [];
  const required = new Set<string>(object.required ?? []);
  const rows: FieldRow[] = [];
  for (const [name, property] of Object.entries<JsonSchema>(object.properties ?? {})) {
    const path = `${prefix}${name}`;
    const doc = (docs.get(path) ?? docs.get(name) ?? property.description ?? "").trim();
    const limit = limits(property);
    const description = [doc, limit ? `${limit.charAt(0).toUpperCase()}${limit.slice(1)}.` : ""].filter(Boolean).join(" ");
    rows.push({
      name: path,
      type: typeName(property),
      required: required.has(name),
      default: property.default === undefined ? "" : JSON.stringify(property.default),
      description: description.replace(/\s+/g, " "),
    });
    if (depth > 1) {
      const nested = objectMembers(property);
      if (nested) rows.push(...fieldRows(nested, docs, depth - 1, `${path}.`));
      else if (property.type === "array" && property.items && objectMembers(property.items)) {
        rows.push(...fieldRows(property.items, docs, depth - 1, `${path}[].`));
      }
    }
  }
  return rows;
}
