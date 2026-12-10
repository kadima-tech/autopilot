/**
 * Components for the types `docs/api` names by `$ref`, from the contracts
 * crate's export: the API reference never restates a type by hand. A
 * component brings the components it refers to with it.
 */
import { contracts } from "./contracts";
import type { JsonSchema } from "./schema";

const REF = "#/components/schemas/";

export interface TypeComponents {
  /** Components produced so far, by name. */
  schemas: Map<string, JsonSchema>;
  /** Asks for a component; returns false when the contracts have no type of that name. */
  request(name: string): boolean;
}

function references(schema: unknown, found: Set<string>): Set<string> {
  if (Array.isArray(schema)) for (const item of schema) references(item, found);
  else if (schema && typeof schema === "object") {
    for (const [key, value] of Object.entries(schema)) {
      if (key === "$ref" && typeof value === "string" && value.startsWith(REF)) found.add(value.slice(REF.length));
      else references(value, found);
    }
  }
  return found;
}

export function typeComponents(): TypeComponents {
  const schemas = new Map<string, JsonSchema>();
  const all = contracts().schemas;
  const request = (name: string): boolean => {
    if (schemas.has(name)) return true;
    const schema = all[name];
    if (!schema) return false;
    schemas.set(name, { ...schema, "x-generated": "rust" });
    for (const referenced of references(schema, new Set())) request(referenced);
    return true;
  };
  return { schemas, request };
}
