/**
 * Keyboard and send-path rules for the project-manager composer.
 *
 * Return sends, Shift+Return is left to the textarea so the browser inserts a
 * newline, and an Enter that belongs to an IME composition is never treated as
 * a send. The send helpers are shared by the textarea and the Send button so a
 * message can only leave the composer once.
 */

export interface PlanningComposerKey {
  key: string;
  shiftKey?: boolean;
  isComposing?: boolean;
  /** Safari reports 229 for the Enter that commits an IME composition. */
  keyCode?: number;
}

export type PlanningComposerKeyAction = "send" | "newline" | "ignore";

export function planningComposerKey(event: PlanningComposerKey): PlanningComposerKeyAction {
  if (event.key !== "Enter") return "ignore";
  if (event.isComposing || event.keyCode === 229) return "ignore";
  return event.shiftKey ? "newline" : "send";
}

/**
 * Applies the key rule to a real keydown: only a send is prevented and routed
 * to the shared send path. A newline or an IME key is left untouched so the
 * browser can insert the line break or finish the composition.
 */
export function handlePlanningComposerKey(
  event: PlanningComposerKey & { preventDefault: () => void },
  send: () => void,
): PlanningComposerKeyAction {
  const action = planningComposerKey(event);
  if (action !== "send") return action;
  event.preventDefault();
  send();
  return action;
}

export interface PlanningReplyRequest {
  text: string;
  requestId: string;
  /** Per-turn harness and model override; absent means the project setting. */
  adapter?: string;
  model?: string;
}

export type PlanningReplyResult =
  | { status: "sent"; conversationId: string; requestId: string }
  | { status: "ignored" }
  | { status: "failed"; error: string };

/**
 * The single send path for a reply.
 *
 * The synchronous `inFlight` guard closes the gap between a second Return (or a
 * click arriving before React disables the button) and the next render. A
 * request key is kept after a failure so retrying the same draft is idempotent
 * on the server, and cleared after success so the next reply gets a new one.
 */
export async function sendPlanningReply({
  text,
  busy,
  active,
  inFlight,
  requestKey,
  createRequestId,
  resolveConversation,
  post,
  adapter,
  model,
}: {
  text: string;
  busy: boolean;
  active: boolean;
  inFlight: { current: boolean };
  requestKey: { current: string | null };
  createRequestId: () => string;
  resolveConversation: () => Promise<string>;
  post: (conversationId: string, body: PlanningReplyRequest) => Promise<unknown>;
  adapter?: string;
  model?: string;
}): Promise<PlanningReplyResult> {
  const trimmed = text.trim();
  if (!trimmed || busy || active || inFlight.current) return { status: "ignored" };

  inFlight.current = true;
  try {
    const conversationId = await resolveConversation();
    requestKey.current ??= createRequestId();
    const requestId = requestKey.current;
    await post(conversationId, {
      text: trimmed,
      requestId,
      ...(adapter?.trim() ? { adapter: adapter.trim() } : {}),
      ...(model?.trim() ? { model: model.trim() } : {}),
    });
    requestKey.current = null;
    return { status: "sent", conversationId, requestId };
  } catch (error) {
    return { status: "failed", error: error instanceof Error ? error.message : String(error) };
  } finally {
    inFlight.current = false;
  }
}
