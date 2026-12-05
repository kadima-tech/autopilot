/**
 * The command reference: every `POST /api/commands` type, its payload and
 * its documentation, read from `CommandPayloads` in the contracts.
 */
import ts from "typescript";
import type { z } from "zod";
import { CommandPayloads } from "@autopilot/contracts";
import { code, generatedBanner, table, relativePath } from "./markdown";
import { fieldRows, toJsonSchema } from "./schema";
import { constInitializer, fieldDocs, jsDoc, parse, propertyName, zodObjectLiteral } from "./tsdoc";

export const COMMANDS_SOURCE = "packages/contracts/src/index.ts";
export const COMMANDS_PAGE = "docs/portal/reference/commands.md";

export interface CommandDoc {
  type: string;
  description: string;
  fieldDocs: Map<string, string>;
}

export function readCommands(): CommandDoc[] {
  const source = parse(COMMANDS_SOURCE);
  const literal = constInitializer(source, "CommandPayloads");
  const object = literal && ts.isAsExpression(literal) ? literal.expression : literal;
  if (!object || !ts.isObjectLiteralExpression(object)) throw new Error(`${COMMANDS_SOURCE}: CommandPayloads is not an object literal`);
  const docs: CommandDoc[] = [];
  for (const property of object.properties) {
    if (!ts.isPropertyAssignment(property)) continue;
    const type = propertyName(property.name);
    let schemaNode: ts.Node = property.initializer;
    if (ts.isIdentifier(schemaNode)) schemaNode = constInitializer(source, schemaNode.text) ?? schemaNode;
    docs.push({
      type,
      description: jsDoc(property),
      fieldDocs: fieldDocs(zodObjectLiteral(schemaNode), source),
    });
  }
  const known = new Set(Object.keys(CommandPayloads));
  for (const doc of docs) if (!known.has(doc.type)) throw new Error(`Command ${doc.type} was parsed but is not in CommandPayloads at runtime`);
  return docs;
}

export function renderCommandsPage(commands: CommandDoc[]): string {
  const groups = new Map<string, CommandDoc[]>();
  for (const command of commands) {
    const group = command.type.split(".")[0]!;
    groups.set(group, [...(groups.get(group) ?? []), command]);
  }
  const lines = [
    generatedBanner(`CommandPayloads in ${COMMANDS_SOURCE}`),
    "",
    "# Commands",
    "",
    "Most writes are commands: `POST /api/commands` with `{ \"type\": \"…\", \"payload\": { … } }`, " +
      "optionally with an `x-idempotency-key` header so a retry replays the first answer instead of running twice. " +
      `The payload is validated by the command's zod schema in [\`${COMMANDS_SOURCE}\`](${relativePath(COMMANDS_PAGE, COMMANDS_SOURCE)}); ` +
      "a field with a default may be left out. An unknown type is refused with `400`.",
    "",
    `${commands.length} command types.`,
    "",
    table(
      ["Group", "Commands"],
      [...groups].map(([group, members]) => [`[${group}](#${group.toLowerCase()})`, members.map((m) => code(m.type)).join(", ")]),
    ),
    "",
  ];
  for (const [group, members] of groups) {
    lines.push(`## ${group}`, "");
    for (const command of members) {
      lines.push(`### ${command.type}`, "");
      if (command.description) lines.push(command.description, "");
      const schema = toJsonSchema((CommandPayloads as Record<string, z.ZodType>)[command.type]!);
      const rows = fieldRows(schema, command.fieldDocs);
      if (rows.length === 0) lines.push("No payload fields.", "");
      else
        lines.push(
          table(
            ["Field", "Type", "Required", "Default", "Description"],
            rows.map((row) => [code(row.name), row.type, row.required ? "yes" : "", row.default ? code(row.default) : "", row.description]),
          ),
          "",
        );
    }
  }
  return lines.join("\n");
}
