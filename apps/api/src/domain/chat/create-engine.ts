import type { Db } from "../../db";
import type { CommandService } from "../commands";
import type { DesignAgentService } from "../design-agent";
import type { PlanningService } from "../planning";
import type { EventStore } from "../store";
import { SupervisorService } from "../supervisor";
import { ChatEngine } from "./engine";
import { DesignChatHandler, type DesignStopSink } from "./handlers/design";
import { PlanningChatHandler, type PlanningStopSink } from "./handlers/planning";
import { WorkstreamChatHandler } from "./handlers/workstream";

export interface ChatRuntime extends PlanningStopSink, DesignStopSink {
  wake(): void;
}

/** The engine with every surface's handler, attached to CommandService so the legacy commands route through it. */
export function createChatEngine(deps: {
  db: Db;
  store: EventStore;
  commands: CommandService;
  planning: PlanningService;
  design?: DesignAgentService | null;
  supervisor?: SupervisorService;
  runtime?: ChatRuntime | null;
}): ChatEngine {
  const { db, store, commands, planning } = deps;
  const runtime = () => deps.runtime ?? null;
  const supervisor = deps.supervisor ?? new SupervisorService(db, store, planning, () => engine);
  const engine: ChatEngine = new ChatEngine(
    db,
    store,
    [
      supervisor,
      new WorkstreamChatHandler(db, store, commands, planning.threads),
      new PlanningChatHandler(db, planning, runtime, commands),
      new DesignChatHandler(db, store, commands, runtime, deps.design ?? null),
    ],
    { wake: () => deps.runtime?.wake() },
  );
  commands.attachChatEngine(engine);
  planning.attachTurnEnded((ref, status) => engine.turnEnded(ref, status));
  return engine;
}
