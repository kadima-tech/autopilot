/**
 * Comments read from TypeScript source with the compiler's parser, so a
 * reference page shows the same words the code is documented with.
 */
import ts from "typescript";
import { read } from "./repo";

const cache = new Map<string, ts.SourceFile>();

export function parse(file: string): ts.SourceFile {
  let source = cache.get(file);
  if (!source) {
    source = ts.createSourceFile(file, read(file), ts.ScriptTarget.Latest, true);
    cache.set(file, source);
  }
  return source;
}

/** The text of the `/** ... *\/` comments directly above a node, tags dropped, joined into prose. */
export function jsDoc(node: ts.Node): string {
  const source = node.getSourceFile();
  const ranges = ts.getLeadingCommentRanges(source.text, node.getFullStart()) ?? [];
  const docs = ranges
    .map((range) => source.text.slice(range.pos, range.end))
    .filter((text) => text.startsWith("/**"))
    .map((text) =>
      text
        .replace(/^\/\*\*/, "")
        .replace(/\*\/$/, "")
        .split("\n")
        .map((line) => line.replace(/^\s*\* ?/, ""))
        .filter((line) => !/^\s*@/.test(line))
        .join("\n"),
    );
  return docs
    .join("\n\n")
    .split(/\n\s*\n/)
    .map((paragraph) => paragraph.replace(/\s+/g, " ").trim())
    .filter(Boolean)
    .join("\n\n");
}

export function propertyName(name: ts.PropertyName): string {
  if (ts.isIdentifier(name) || ts.isStringLiteral(name) || ts.isNumericLiteral(name)) return name.text;
  return name.getText();
}

/** The `{ ... }` passed to `z.object` / `z.looseObject` / `z.strictObject` somewhere in an expression. */
export function zodObjectLiteral(expression: ts.Node): ts.ObjectLiteralExpression | null {
  let found: ts.ObjectLiteralExpression | null = null;
  const visit = (node: ts.Node) => {
    if (found) return;
    if (
      ts.isCallExpression(node) &&
      /^z\.(object|looseObject|strictObject)$/.test(node.expression.getText().replace(/\s+/g, "")) &&
      node.arguments[0] &&
      ts.isObjectLiteralExpression(node.arguments[0])
    ) {
      found = node.arguments[0];
      return;
    }
    ts.forEachChild(node, visit);
  };
  visit(expression);
  return found;
}

/** Field name → its JSDoc, for an object literal's properties (spread members are followed one level). */
export function fieldDocs(literal: ts.ObjectLiteralExpression | null, source?: ts.SourceFile): Map<string, string> {
  const docs = new Map<string, string>();
  if (!literal) return docs;
  for (const property of literal.properties) {
    if ((ts.isPropertyAssignment(property) || ts.isShorthandPropertyAssignment(property)) && property.name) {
      const doc = jsDoc(property);
      if (doc) docs.set(propertyName(property.name), doc);
    } else if (ts.isSpreadAssignment(property) && ts.isIdentifier(property.expression) && source) {
      const target = constInitializer(source, property.expression.text);
      if (target && ts.isObjectLiteralExpression(target)) for (const [key, doc] of fieldDocs(target, source)) docs.set(key, doc);
    }
  }
  return docs;
}

/** The initializer of a top-level `const NAME = ...`, and the statement that declares it. */
export function constDeclaration(source: ts.SourceFile, name: string): { statement: ts.VariableStatement; initializer: ts.Expression } | null {
  for (const statement of source.statements) {
    if (!ts.isVariableStatement(statement)) continue;
    for (const declaration of statement.declarationList.declarations) {
      if (ts.isIdentifier(declaration.name) && declaration.name.text === name && declaration.initializer) {
        return { statement, initializer: declaration.initializer };
      }
    }
  }
  return null;
}

export function constInitializer(source: ts.SourceFile, name: string): ts.Expression | null {
  return constDeclaration(source, name)?.initializer ?? null;
}

/** JSDoc on each field of a zod schema declared as `const NAME = z.object({...})`. */
export function zodFieldDocs(file: string, name: string): Map<string, string> {
  const source = parse(file);
  const initializer = constInitializer(source, name);
  return initializer ? fieldDocs(zodObjectLiteral(initializer), source) : new Map();
}

export function flat(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}
