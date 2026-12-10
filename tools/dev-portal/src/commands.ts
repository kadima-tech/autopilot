/**
 * The command reference: every `POST /api/commands` type, its payload and
 * its documentation, from the contracts crate.
 */
import { CONTRACTS_SOURCE, contracts, inline } from "./contracts";
import { code, generatedBanner, table, relativePath } from "./markdown";
import { fieldRows, type JsonSchema } from "./schema";

export const COMMANDS_SOURCE = `${CONTRACTS_SOURCE}/commands.rs`;
export const COMMANDS_PAGE = "docs/portal/reference/commands.md";

export interface CommandDoc {
  type: string;
  description: string;
  payload: JsonSchema;
}

export function readCommands(): CommandDoc[] {
  return contracts().commands.map((command) => ({ type: command.type, description: command.description, payload: inline(command.payload) }));
}

export function renderCommandsPage(commands: CommandDoc[]): string {
  const groups = new Map<string, CommandDoc[]>();
  for (const command of commands) {
    const group = command.type.split(".")[0]!;
    groups.set(group, [...(groups.get(group) ?? []), command]);
  }
  const lines = [
    generatedBanner(`the command payloads in ${COMMANDS_SOURCE}`),
    "",
    "# Commands",
    "",
    "Most writes are commands: `POST /api/commands` with `{ \"type\": \"…\", \"payload\": { … } }`, " +
      "optionally with an `x-idempotency-key` header so a retry replays the first answer instead of running twice. " +
      `The payload is validated by the command's contract in [\`${COMMANDS_SOURCE}\`](${relativePath(COMMANDS_PAGE, COMMANDS_SOURCE)}); ` +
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
      const rows = fieldRows(command.payload);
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
