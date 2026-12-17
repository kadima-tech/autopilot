import { contracts } from "./contracts";
import type { JsonSchema } from "./schema";

const REF = "#/components/schemas/";

export interface TypeComponents {
  schemas: Map<string, JsonSchema>;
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
