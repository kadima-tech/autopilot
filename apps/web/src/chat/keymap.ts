/**
 * The one composer keymap: Enter sends, Shift+Enter inserts a newline and
 * Cmd/Ctrl+Enter sends now (interrupting a running turn where allowed). An
 * Enter that commits an IME composition never sends.
 */
export interface ComposerKey {
  key: string;
  shiftKey?: boolean;
  metaKey?: boolean;
  ctrlKey?: boolean;
  isComposing?: boolean;
  /** Safari reports 229 for the Enter that commits an IME composition. */
  keyCode?: number;
}

export type ComposerKeyAction = "send" | "send-now" | "newline" | "ignore";

export function composerKeyAction(event: ComposerKey): ComposerKeyAction {
  if (event.key !== "Enter") return "ignore";
  if (event.isComposing || event.keyCode === 229) return "ignore";
  if (event.metaKey || event.ctrlKey) return "send-now";
  return event.shiftKey ? "newline" : "send";
}

export function isApplePlatform(): boolean {
  if (typeof navigator === "undefined") return true;
  return /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent || "");
}

export function composerKeyHint({ interrupt, queue }: { interrupt: boolean; queue: boolean }): string {
  const mod = isApplePlatform() ? "⌘↵" : "Ctrl+↵";
  const send = queue ? "↵ queue" : "↵ send";
  return interrupt ? `${send} · ⇧↵ new line · ${mod} send now` : `${send} · ⇧↵ new line`;
}
