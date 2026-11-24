import type { Db } from "../db";
import type { CommandService } from "./commands";

export interface FixtureComputer {
  id: string;
  name: string;
  /** Its "Agents at once" limit. */
  max: number;
  /** Turns leased to it now. */
  active: number;
}

/**
 * Connect computers with these agent slots, as the worker hub reports them,
 * so a start sees the fleet's real capacity without a live worker.
 */
export async function connectComputers(db: Db, commands: CommandService, computers: FixtureComputer[]): Promise<void> {
  for (const computer of computers) {
    await db.rows(`insert into runtimes (id, name, token, status) values ($1,$2,'t','online')`, [computer.id, computer.name]);
  }
  commands.attachHub({
    wake: () => undefined,
    agentSlots: () => computers.map((computer) => ({ runtimeId: computer.id, max: computer.max, active: computer.active })),
  } as unknown as Parameters<CommandService["attachHub"]>[0]);
}
