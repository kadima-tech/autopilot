import type { ChatEntry, ChatSpec, ChatTurnState } from "@autopilot/contracts";
import type { ComposerSendOptions, ComposerSendResult } from "./ChatComposer";

/** An entry as the web renders it. Workstream system lines keep their payload for their rich line. */
export type WebChatEntry = ChatEntry & { payload?: Record<string, unknown> };

/** The parts of a `ChatSpec` the client renders from. */
export type ChatClientSpec = Pick<ChatSpec, "surface" | "composer">;

export interface ChatSourceView {
  entries: WebChatEntry[];
  turn: ChatTurnState | null;
  hasOlder: boolean;
  loading: boolean;
  loadingOlder: boolean;
  error: string | null;
  /** Changes when a page of older entries lands, which is when the timeline restores its scroll anchor. */
  version: number;
}

/**
 * Where a chat's transcript comes from and where its commands go. Each surface
 * has one hook that builds it (`sources/`); they are the only code that knows
 * a surface's endpoints, so moving to the `chat.*` commands changes them alone.
 */
export interface ChatSource {
  view: ChatSourceView;
  send(text: string, options: ComposerSendOptions): Promise<ComposerSendResult>;
  stop?: () => Promise<ComposerSendResult | void>;
  decide(targetId: string, decision: string, ids?: string[]): unknown;
  /**
   * Fetches the previous page, or returns null when there is none to fetch.
   * `onPage` runs in the same update that adds the page, with the number of
   * rows it added. The promise resolves false when the fetch failed.
   */
  loadOlder(onPage?: (added: number) => void): Promise<boolean> | null;
}

export const EMPTY_VIEW: ChatSourceView = {
  entries: [],
  turn: null,
  hasOlder: false,
  loading: false,
  loadingOlder: false,
  error: null,
  version: 0,
};
