/** Hand-written schemas are made strict for checking, so an undocumented field is a documentation bug; `x-generated` components stay as their types say. */
import Ajv2020 from "ajv/dist/2020.js";
import type { JsonSchema } from "./schema";

type AjvInstance = InstanceType<typeof Ajv2020>;

function strict(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(strict);
  if (!value || typeof value !== "object") return value;
  const object = value as JsonSchema;
  if (object["x-generated"]) return object;
  const copy: JsonSchema = {};
  for (const [key, child] of Object.entries(object)) copy[key] = strict(child);
  if (copy.properties && typeof copy.properties === "object" && copy.additionalProperties === undefined && !copy.allOf) {
    copy.additionalProperties = false;
  }
  return copy;
}

export interface SpecValidator {
  /** Problems with `instance` against `schema`, empty when it fits. */
  check(schema: JsonSchema, instance: unknown, options?: { strict?: boolean }): string[];
}

export function specValidator(spec: JsonSchema): SpecValidator {
  const compiled = new Map<string, (value: unknown) => boolean>();
  const instances = new Map<boolean, AjvInstance>();
  const ajvFor = (isStrict: boolean): AjvInstance => {
    let ajv = instances.get(isStrict);
    if (!ajv) {
      ajv = new Ajv2020({ strict: false, allErrors: true, validateFormats: false });
      const schemas = (spec.components?.schemas ?? {}) as Record<string, JsonSchema>;
      const components = { schemas: Object.fromEntries(Object.entries(schemas).map(([name, schema]) => [name, isStrict ? strict(schema) : schema])) };
      ajv.addSchema({ $id: "autopilot-openapi", components }, "autopilot-openapi");
      instances.set(isStrict, ajv);
    }
    return ajv;
  };
  return {
    check(schema, instance, { strict: isStrict = true } = {}) {
      const ajv = ajvFor(isStrict);
      const prepared = JSON.stringify(isStrict ? strict(schema) : schema).replace(/"#\/components\//g, '"autopilot-openapi#/components/');
      let validate = compiled.get(`${isStrict}:${prepared}`) as ((value: unknown) => boolean) & { errors?: Array<{ instancePath: string; message?: string; params?: unknown }> };
      if (!validate) {
        validate = ajv.compile(JSON.parse(prepared)) as unknown as typeof validate;
        compiled.set(`${isStrict}:${prepared}`, validate);
      }
      if (validate(instance)) return [];
      return (validate.errors ?? []).map((error) => `${error.instancePath || "(root)"} ${error.message ?? "is invalid"}${error.params && "additionalProperty" in (error.params as object) ? `: ${(error.params as { additionalProperty: string }).additionalProperty}` : ""}`);
    },
  };
}
