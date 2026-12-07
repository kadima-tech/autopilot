import type { z } from "zod";
import type { CommandPayloads, CommandType } from "./index";

/** A command's payload after `parseCommand`: defaults applied. */
export type CommandPayload<T extends CommandType> = z.output<(typeof CommandPayloads)[T]>;

/** What a client may send for a command: fields with defaults are optional. */
export type CommandPayloadInput<T extends CommandType> = z.input<(typeof CommandPayloads)[T]>;

/** What a command answered (`POST /api/commands`). */
export interface CommandResult {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: string;
}
