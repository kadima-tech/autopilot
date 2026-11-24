import type { ChatRef } from "@autopilot/contracts";
import type { Db } from "../../../db";
import type { PlanningService } from "../../planning";
import type { ClaimOptions, EndedTurn, LeaseCompleteMessage, LeaseEventMessage, LeaseFence, LeaseGrant, TurnSource } from "../turn-source";

/** PM, breakout and canvas agent turns: chat_turns rows driven by PlanningService. */
export class PlanningTurnSource implements TurnSource {
  readonly surface = "planning" as const;
  readonly handles = ["planning", "breakout", "canvas"] as const;

  constructor(private db: Db, private planning: PlanningService) {}

  get activeCount() { return this.planning.activeCount; }
  activeForRuntime(runtimeId: string) { return this.planning.activeForRuntime(runtimeId); }

  claimNext(runtimeId: string, adapters: string[], options?: ClaimOptions): Promise<LeaseGrant | null> {
    return this.planning.lease(runtimeId, adapters, options);
  }

  async onHeartbeat(runtimeId: string, msg: LeaseFence) {
    await this.planning.handle(runtimeId, { type: "planning.heartbeat", ...msg });
  }

  async onEvent(runtimeId: string, msg: LeaseEventMessage) {
    await this.planning.handle(runtimeId, { type: "planning.event", ...msg });
  }

  async onComplete(runtimeId: string, msg: LeaseCompleteMessage): Promise<ChatRef | null> {
    const { output: _output, ...complete } = msg;
    await this.planning.handle(runtimeId, { type: "planning.complete", ...complete });
    const turn = await this.db.one<{ surface: ChatRef["surface"]; chat_id: string }>(`select surface, chat_id from chat_turns where id = $1`, [msg.runId]);
    return turn ? { surface: turn.surface, id: turn.chat_id } : null;
  }

  expire(): Promise<EndedTurn[]> {
    return this.planning.expireTurns();
  }

  async recover() {
    const running = await this.db.one<{ n: number }>(
      `select count(*)::int as n from chat_turns where status = 'running' and surface in ('planning','breakout','canvas')`,
    );
    await this.planning.recover();
    return Number(running?.n ?? 0);
  }

  async cancel(turnId: string) {
    const ended = await this.planning.cancelTurn(turnId);
    return ended ? { runtimeId: ended.runtimeId, released: true } : null;
  }
}
