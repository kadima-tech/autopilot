import { useCallback, useMemo, useRef } from "react";
import { HARNESS_DEFAULT_MODEL, type ChatRef, type PlanningAction } from "@autopilot/contracts";
import { planningRequest, sendPlanningReply } from "../../lib/planning";
import { store } from "../../lib/store";
import type { ComposerSendOptions, ComposerSendResult } from "../ChatComposer";
import type { ChatSource } from "../source";
import { useServerChat } from "./useServerChat";

const conversationBase = (id: string) => `/api/planning/conversations/${encodeURIComponent(id)}`;

export interface PlanningChat {
  source: ChatSource;
  /** A changed draft or harness choice is a new message, so it gets a new idempotency key. */
  resetRequestKey(): void;
  decideAction(action: PlanningAction, decision: "apply" | "dismiss"): Promise<void>;
  decideRefinement(sessionId: string, decision: "apply" | "dismiss", actionIds?: string[]): Promise<void>;
  refresh(): Promise<void>;
}

/**
 * A PM or breakout conversation. Entries come from `GET /api/chat/planning|breakout/:id`
 * (the stored stream projected on the server), refreshed as its rows stream in
 * and on every planning hint (`refreshKey`). Messages go through the planning
 * message endpoint with a request key, so a retried send is idempotent.
 */
export function usePlanningChat({
  ref,
  refreshKey,
  active,
  resolveConversation,
  onSent,
  onStopped,
  perform = (fn) => fn(),
}: {
  ref: ChatRef | null;
  refreshKey?: unknown;
  /** A turn is queued or running; a reply waits for it. */
  active: boolean;
  /** The conversation to send to, creating one when none is open yet. */
  resolveConversation: () => Promise<string>;
  onSent?: (conversationId: string) => void | Promise<void>;
  onStopped?: () => void | Promise<void>;
  /** The surface's busy/error wrapper for a decision. */
  perform?: (fn: () => Promise<void>) => Promise<unknown>;
}): PlanningChat {
  const chat = useServerChat(ref, { refreshKey });
  const { refresh } = chat;
  const requestKey = useRef<string | null>(null);
  const sending = useRef(false);
  const live = useRef({ ref, active, resolveConversation, onSent, onStopped, perform, entries: chat.view.entries });
  live.current = { ref, active, resolveConversation, onSent, onStopped, perform, entries: chat.view.entries };

  const send = useCallback(async (text: string, { adapter, model }: ComposerSendOptions): Promise<ComposerSendResult> => {
    try {
      const result = await sendPlanningReply({
        text,
        busy: false,
        active: live.current.active,
        inFlight: sending,
        requestKey,
        adapter: adapter || undefined,
        model: model || (adapter ? HARNESS_DEFAULT_MODEL : undefined),
        createRequestId: () => crypto.randomUUID(),
        resolveConversation: () => live.current.resolveConversation(),
        post: (id, body) => planningRequest(conversationBase(id) + "/messages", "POST", body),
      });
      if (result.status === "failed") return { ok: false, error: result.error };
      if (result.status === "ignored") return { ok: false, error: "The project manager is still answering the previous message." };
      await live.current.onSent?.(result.conversationId);
      void refresh();
      return { ok: true };
    } catch (error) {
      return { ok: false, error: error instanceof Error ? error.message : String(error) };
    }
  }, [refresh]);

  const stop = useCallback(async (): Promise<ComposerSendResult> => {
    const current = live.current.ref;
    if (!current) return { ok: false, error: "No conversation is open." };
    try {
      await planningRequest(conversationBase(current.id) + "/stop", "POST", {});
      await live.current.onStopped?.();
      void refresh();
      return { ok: true };
    } catch (error) {
      return { ok: false, error: error instanceof Error ? error.message : String(error) };
    }
  }, [refresh]);

  const afterDecision = useCallback(async () => {
    await store.refreshProjectTasks();
    await store.refreshSnapshot();
    void refresh();
  }, [refresh]);

  const decideAction = useCallback(
    async (action: PlanningAction, decision: "apply" | "dismiss") => {
      await live.current.perform(async () => {
        await planningRequest(conversationBase(action.conversationId) + `/actions/${encodeURIComponent(action.id)}`, "POST", { decision });
        await afterDecision();
      });
    },
    [afterDecision],
  );

  const decideRefinement = useCallback(
    async (sessionId: string, decision: "apply" | "dismiss", actionIds?: string[]) => {
      const current = live.current.ref;
      if (!current) return;
      await live.current.perform(async () => {
        await planningRequest(
          conversationBase(current.id) + `/refinements/${encodeURIComponent(sessionId)}/decisions`,
          "POST",
          { decision, ...(actionIds?.length ? { actionIds } : {}) },
        );
        await afterDecision();
      });
    },
    [afterDecision],
  );

  /** A widget's decision: a refinement session's proposals, or one proposed action. */
  const decide = useCallback(
    (targetId: string, decision: string, ids?: string[]) => {
      const verdict = decision === "apply" ? "apply" : "dismiss";
      for (const entry of live.current.entries) {
        const data = entry.widget?.data as { session?: { id?: string }; kind?: string; action?: PlanningAction } | undefined;
        if (entry.widget?.type === "planning.refinement" && data?.session?.id === targetId) return decideRefinement(targetId, verdict, ids);
        if (entry.widget?.type === "planning.action" && data?.kind === "proposal" && data.action?.id === targetId) return decideAction(data.action, verdict);
      }
      return undefined;
    },
    [decideAction, decideRefinement],
  );

  const source = useMemo<ChatSource>(
    () => ({ view: chat.view, send, stop, decide, loadOlder: chat.loadOlder }),
    [chat.view, send, stop, decide, chat.loadOlder],
  );
  const resetRequestKey = useCallback(() => {
    requestKey.current = null;
  }, []);
  return { source, resetRequestKey, decideAction, decideRefinement, refresh };
}
