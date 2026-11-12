import { useCallback, useMemo, useRef } from "react";
import { chatEntriesFromDesign, type ChatRef, type DesignReviewView } from "@autopilot/contracts";
import { postCommand, type CommandResponse } from "../../lib/api";
import type { ComposerSendResult } from "../ChatComposer";
import type { ChatSource } from "../source";
import { useServerChat } from "./useServerChat";

function optionName(review: DesignReviewView | null, optionId: string): string {
  for (const version of review?.versions ?? []) {
    const option = [...(version.artifact.options ?? []), ...(version.artifact.directions ?? [])].find((item) => item.id === optionId);
    if (option) return option.name;
  }
  return optionId;
}

/**
 * A design review's conversation. Entries come from `GET /api/chat/design/:id`:
 * the stored agent stream of newer runs placed among the review record's brief,
 * stage outputs and gates. Until that page lands, or for a server without the
 * route, the conversation is derived from the review record itself.
 *
 * Messages go through `design.message.send` and a pick through
 * `design.design.pick`; each command's result goes to `onResult` so the
 * surface can apply the review it returns.
 */
export function useDesignChat({
  reviewId,
  review,
  picks,
  onResult,
}: {
  reviewId: string;
  review: DesignReviewView | null;
  /** The harness and model the next run should use. */
  picks: () => { harness?: string; model?: string };
  onResult?: (result: CommandResponse) => void;
}): ChatSource {
  const ref = useMemo<ChatRef>(() => ({ surface: "design", id: reviewId }), [reviewId]);
  const fallback = useMemo(() => (review ? chatEntriesFromDesign(review) : []), [review]);
  // Every review change (a stage finished, a gate decided, progress moved) can move the transcript.
  const chat = useServerChat(ref, { refreshKey: review, fallback });
  const { refresh } = chat;
  const live = useRef({ review, picks, onResult });
  live.current = { review, picks, onResult };

  const send = useCallback(async (text: string): Promise<ComposerSendResult> => {
    if (!live.current.review) return { ok: false, error: "This design is still loading." };
    const result = await postCommand("design.message.send", { reviewId, text, ...live.current.picks() });
    if (!result.ok) return { ok: false, error: result.error ?? "The agent could not read this message." };
    live.current.onResult?.(result);
    void refresh();
    return { ok: true };
  }, [reviewId, refresh]);

  /** Picks one of the designs; throws with the server's reason when it is refused. */
  const decide = useCallback(async (optionId: string) => {
    const name = optionName(live.current.review, optionId);
    const result = await postCommand("design.design.pick", { reviewId, optionId, note: `Picked ${name}.` });
    if (!result.ok) throw new Error(result.error ?? "The design could not be handed off.");
    live.current.onResult?.(result);
    void refresh();
  }, [reviewId, refresh]);

  return useMemo<ChatSource>(
    () => ({ view: chat.view, send, decide, loadOlder: chat.loadOlder }),
    [chat.view, send, decide, chat.loadOlder],
  );
}
