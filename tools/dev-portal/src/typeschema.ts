/**
 * JSON Schema for the types the code already declares, so the API reference
 * never restates a type by hand:
 *
 * - a zod schema exported by `@autopilot/contracts` (`FooSchema` or `Foo`)
 *   becomes what that schema accepts (`io: "input"`), the shape of a request;
 * - otherwise an exported TypeScript interface or type alias named `Foo`, in
 *   the contracts, the API's `src/domain` or a built-in plugin, is read with
 *   the compiler's type checker. That is how read models (`ProjectView`, `WorkstreamView`, …)
 *   reach the reference.
 *
 * Named types reached from a converted type become `$ref`s to components of
 * their own, so each is written once.
 */
import ts from "typescript";
import type { z } from "zod";
import * as contracts from "@autopilot/contracts";
import { abs, walk } from "./repo";
import { toJsonSchema, type JsonSchema } from "./schema";

/** Where named types are looked up, in order: a name in an earlier source wins. */
const TYPE_SOURCES = ["packages/contracts/src", "apps/plugin-host/src/domain", "plugins"];

let program: ts.Program | null = null;
let checker: ts.TypeChecker;
let exported: Map<string, ts.Declaration[]>;

function setup(): void {
  if (program) return;
  const roots = TYPE_SOURCES.flatMap((dir) => walk(dir, (file) => file.endsWith(".ts") && !file.endsWith(".test.ts"))).map(abs);
  program = ts.createProgram(roots, {
    target: ts.ScriptTarget.ES2022,
    module: ts.ModuleKind.ESNext,
    moduleResolution: ts.ModuleResolutionKind.Bundler,
    strict: true,
    skipLibCheck: true,
    noEmit: true,
    resolveJsonModule: true,
  });
  checker = program.getTypeChecker();
  exported = new Map();
  // Earlier sources win a name: the contracts' `WorkstreamStats` is the component,
  // and the API's own type of that name is written inline where it is used.
  const files = [...program.getSourceFiles()].sort((a, b) => sourceRank(a.fileName) - sourceRank(b.fileName));
  for (const file of files) {
    if (sourceRank(file.fileName) === Infinity || file.fileName.endsWith(".test.ts")) continue;
    for (const statement of file.statements) {
      const isExported = (ts.getCombinedModifierFlags(statement as unknown as ts.Declaration) & ts.ModifierFlags.Export) !== 0;
      if (!isExported) continue;
      if (ts.isInterfaceDeclaration(statement) || ts.isTypeAliasDeclaration(statement)) {
        const list = exported.get(statement.name.text);
        if (!list) exported.set(statement.name.text, [statement]);
        else if (list[0]!.getSourceFile() === file) list.push(statement); // interface merging
      }
    }
  }
}

function sourceRank(file: string): number {
  const index = TYPE_SOURCES.findIndex((dir) => file.startsWith(abs(dir) + "/"));
  return index < 0 ? Infinity : index;
}

/** True when `declaration` is the one a component of its name is made from. */
function isComponent(declaration: ts.Declaration | undefined, name: string): boolean {
  return Boolean(declaration && exported.get(name)?.includes(declaration));
}

/** The component name a type is declared under, if any. */
function namedType(type: ts.Type): string | null {
  const alias = type.aliasSymbol;
  if (alias && !type.aliasTypeArguments?.length && isComponent(alias.declarations?.[0], alias.name)) return alias.name;
  const symbol = type.getSymbol();
  if (symbol && symbol.flags & ts.SymbolFlags.Interface && isComponent(symbol.declarations?.[0], symbol.name)) {
    if ((type as ts.TypeReference).typeArguments?.length) return null;
    return symbol.name;
  }
  return null;
}

function docOf(symbol: ts.Symbol): string {
  return ts.displayPartsToString(symbol.getDocumentationComment(checker)).replace(/\s+/g, " ").trim();
}

export interface TypeComponents {
  /** Components produced so far, by name. */
  schemas: Map<string, JsonSchema>;
  /** Asks for a component; returns false when no zod schema or type of that name exists. */
  request(name: string): boolean;
}

function isZod(value: unknown): value is z.ZodType {
  return Boolean(value && typeof value === "object" && "_zod" in (value as object));
}

/**
 * The zod schema a `$ref` written in `docs/api` means by `name`, if any:
 * a zod export of exactly that name, or `<name>Schema` when the type `name`
 * is only its inferred alias. When `name` is also an interface of its own
 * (`MemoryShare` beside `MemoryShareSchema`), the interface wins; the zod
 * schema is then reached by its exact name.
 */
function zodSchemaNamed(name: string): z.ZodType | null {
  const table = contracts as Record<string, unknown>;
  if (isZod(table[name])) return table[name];
  const suffixed = table[`${name}Schema`];
  if (!isZod(suffixed)) return null;
  setup();
  const declarations = exported.get(name) ?? [];
  return declarations.some((declaration) => ts.isInterfaceDeclaration(declaration)) ? null : suffixed;
}

export function typeComponents(): TypeComponents {
  const schemas = new Map<string, JsonSchema>();

  const convert = (type: ts.Type, depth: number, top = false): JsonSchema => {
    if (depth > 20) return {};
    const named = top ? null : namedType(type);
    if (named) {
      // A type's own fields mean the types they name, never a zod input schema of that name.
      request(named, true);
      return { $ref: `#/components/schemas/${named}` };
    }
    const flags = type.flags;
    if (flags & (ts.TypeFlags.Any | ts.TypeFlags.Unknown)) return {};
    if (flags & ts.TypeFlags.Null) return { type: "null" };
    if (flags & ts.TypeFlags.StringLiteral) return { type: "string", const: (type as ts.StringLiteralType).value };
    if (flags & ts.TypeFlags.NumberLiteral) return { type: "number", const: (type as ts.NumberLiteralType).value };
    if (flags & ts.TypeFlags.BooleanLiteral) return { type: "boolean", const: (type as { intrinsicName?: string }).intrinsicName === "true" };
    if (flags & (ts.TypeFlags.String | ts.TypeFlags.TemplateLiteral)) return { type: "string" };
    if (flags & ts.TypeFlags.Number) return { type: "number" };
    if (flags & ts.TypeFlags.Boolean) return { type: "boolean" };
    if (flags & ts.TypeFlags.Union) {
      const members = (type as ts.UnionType).types.filter((member) => !(member.flags & (ts.TypeFlags.Undefined | ts.TypeFlags.Void)));
      const literals = members.filter((member) => member.flags & ts.TypeFlags.StringLiteral);
      const booleans = members.filter((member) => member.flags & ts.TypeFlags.BooleanLiteral);
      const rest = members.filter((member) => !literals.includes(member) && !booleans.includes(member));
      const parts: JsonSchema[] = [];
      if (literals.length) parts.push({ type: "string", enum: literals.map((member) => (member as ts.StringLiteralType).value) });
      if (booleans.length === 2) parts.push({ type: "boolean" });
      else for (const member of booleans) parts.push(convert(member, depth + 1));
      for (const member of rest) parts.push(convert(member, depth + 1));
      if (parts.length === 1) return parts[0]!;
      // `string | null` reads better as one type list than as alternatives.
      const plain = parts.every((part) => Object.keys(part).length === 1 && typeof part.type === "string");
      if (plain) return { type: [...new Set(parts.map((part) => part.type as string))] };
      return { anyOf: parts };
    }
    if (checker.isArrayType(type)) {
      const [item] = checker.getTypeArguments(type as ts.TypeReference);
      return { type: "array", items: item ? convert(item, depth + 1) : {} };
    }
    if (checker.isTupleType(type)) {
      const items = checker.getTypeArguments(type as ts.TypeReference).map((item) => convert(item, depth + 1));
      return { type: "array", prefixItems: items, minItems: items.length, maxItems: items.length };
    }
    if (type.getSymbol()?.name === "Date") return { type: "string", format: "date-time" };
    if (flags & ts.TypeFlags.Object || flags & ts.TypeFlags.Intersection) {
      if (type.getCallSignatures().length) return {};
      const properties: Record<string, JsonSchema> = {};
      const required: string[] = [];
      for (const property of checker.getPropertiesOfType(type)) {
        const declaration = property.valueDeclaration ?? property.declarations?.[0];
        const propertyType = declaration ? checker.getTypeOfSymbolAtLocation(property, declaration) : checker.getTypeOfSymbol(property);
        if (propertyType.getCallSignatures().length && !(propertyType.flags & ts.TypeFlags.Union)) continue;
        const schema = convert(propertyType, depth + 1);
        const doc = docOf(property);
        properties[property.name] = doc ? (schema.$ref ? { allOf: [schema], description: doc } : { ...schema, description: doc }) : schema;
        const optional = (property.flags & ts.SymbolFlags.Optional) !== 0;
        if (!optional) required.push(property.name);
      }
      const result: JsonSchema = { type: "object", properties };
      if (required.length) result.required = required;
      const index = checker.getIndexInfoOfType(type, ts.IndexKind.String);
      if (index) result.additionalProperties = convert(index.type, depth + 1);
      return result;
    }
    return {};
  };

  const request = (name: string, fromType = false): boolean => {
    if (schemas.has(name)) return true;
    const zodSchema = fromType ? null : zodSchemaNamed(name);
    if (zodSchema) {
      const schema = toJsonSchema(zodSchema);
      delete schema.$schema;
      schemas.set(name, { ...schema, "x-generated": "zod" });
      return true;
    }
    setup();
    const declarations = exported.get(name);
    if (!declarations?.length) return false;
    const declaration = declarations[0]!;
    schemas.set(name, {}); // placeholder: a type that refers to itself ends here
    const type = checker.getTypeAtLocation(declaration);
    const schema = convert(type, 0, true);
    const doc = (declaration as ts.Node & { symbol?: ts.Symbol }).symbol ? docOf((declaration as unknown as { symbol: ts.Symbol }).symbol) : "";
    schemas.set(name, { ...schema, ...(doc ? { description: doc } : {}), "x-generated": "typescript" });
    return true;
  };

  return { schemas, request };
}
