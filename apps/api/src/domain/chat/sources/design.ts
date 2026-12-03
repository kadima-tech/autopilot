import type { ChatRef } from "@autopilot/contracts";
import type { Db } from "../../../db";
import type { DesignAgentService } from "../../design-agent";
import type { EndedTurn, LeaseCompleteMessage, LeaseEventMessage, LeaseFence, LeaseGrant, TurnSource } from "../turn-source";

/** Design stage turns: chat_turns rows driven by DesignAgentService. */
export class DesignTurnSource implements TurnSource {
  readonly surface = "design" as const;
  readonly handles = ["design"] as const;
  /**
   * The Rust server grants, counts, expires and recovers these turns
   * (`apps/server/src/domain/design_agent.rs`); a completion it fenced is
   * still finished here.
   */
  serverOwnsTurns = false;

  constructor(private db: Db, private design: DesignAgentService) {}

  activeTotal() { return this.serverOwnsTurns ? 0 : this.design.activeCount; }
  activeForRuntime(runtimeId: string) { return this.serverOwnsTurns ? 0 : this.design.activeForRuntime(runtimeId); }

  claimNext(runtimeId: string, adapters: string[]): Promise<LeaseGrant | null> {
    return this.design.lease(runtimeId, adapters);
  }

  async onHeartbeat(runtimeId: string, msg: LeaseFence) {
    await this.design.handle(runtimeId, { type: "design.heartbeat", ...msg });
  }

  async onEvent(runtimeId: string, msg: LeaseEventMessage) {
    await this.design.handle(runtimeId, { type: "design.event", ...msg } as Parameters<DesignAgentService["handle"]>[1]);
  }

  async onComplete(runtimeId: string, msg: LeaseCompleteMessage): Promise<ChatRef | null> {
    const { output, ...complete } = msg;
    await this.design.handle(runtimeId, { type: "design.complete", ...complete, artifact: output } as Parameters<DesignAgentService["handle"]>[1]);
    const turn = await this.db.one<{ chat_id: string }>(`select chat_id from chat_turns where id = $1`, [msg.runId]);
    return turn ? { surface: "design", id: turn.chat_id } : null;
  }

  async expire(): Promise<EndedTurn[]> {
    return this.serverOwnsTurns ? [] : this.design.expireTurns();
  }

  async recover() {
    if (this.serverOwnsTurns) return 0;
    const running = await this.db.one<{ n: number }>(`select count(*)::int as n from chat_turns where status = 'running' and surface = 'design'`);
    await this.design.recover();
    return Number(running?.n ?? 0);
  }

  async cancel(turnId: string) {
    const ended = await this.design.cancel(turnId);
    return ended ? { runtimeId: ended.runtimeId, released: true } : null;
  }
}
