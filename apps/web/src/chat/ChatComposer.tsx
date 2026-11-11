import { useRef, useState, type ReactNode, type Ref } from "react";
import type { ImageAttachmentInput } from "@autopilot/contracts";
import { AttachmentError, AttachmentStrip, AttachButton, useAttachments } from "../components/Attachments";
import { HarnessModelChoice, type HarnessModelChoiceProps } from "./HarnessModelChoice";
import { composerKeyAction, composerKeyHint, isApplePlatform } from "./keymap";
import type { ComposerPhase, ComposerSpec } from "./spec";

export interface ComposerSendOptions {
  interrupt: boolean;
  attachments: ImageAttachmentInput[];
  adapter?: string;
  model?: string;
}

/** A note is the server's confirmation (queued, interrupting…), shown under the composer. */
export type ComposerSendResult = { ok: true; note?: string | null } | { ok: false; error: string };

export interface ComposerState {
  phase: ComposerPhase;
  /** Another action on the surface is in flight; sending waits for it. */
  busy?: boolean;
  /** Why a send would be refused right now (e.g. an unsupported model). */
  blocked?: string | null;
  /** Surface status, e.g. "Working · Brief". */
  status?: ReactNode;
}

export interface ChatComposerProps {
  spec: ComposerSpec;
  state: ComposerState;
  onSend: (text: string, options: ComposerSendOptions) => Promise<ComposerSendResult>;
  onStop?: () => Promise<ComposerSendResult | void>;
  harness?: HarnessModelChoiceProps;
  ariaLabel: string;
  placeholder?: string;
  sendLabel?: string;
  /** Controlled draft; omit both to let the composer own it. */
  draft?: string;
  onDraftChange?: (next: string) => void;
  leading?: ReactNode;
  trailing?: ReactNode;
  textareaRef?: Ref<HTMLTextAreaElement>;
  className?: string;
}

/**
 * The one composer for every chat. It knows nothing about which chat it is in:
 * the spec says which controls exist, the state says what the turn is doing,
 * and the parent performs the send. The draft is cleared only after the parent
 * reports success, so a refused message stays editable with its error inline.
 */
export function ChatComposer({
  spec,
  state,
  onSend,
  onStop,
  harness,
  ariaLabel,
  placeholder,
  sendLabel = "Send",
  draft: controlledDraft,
  onDraftChange,
  leading,
  trailing,
  textareaRef,
  className,
}: ChatComposerProps) {
  const [ownDraft, setOwnDraft] = useState("");
  const draft = controlledDraft ?? ownDraft;
  const setDraft = (next: string) => {
    if (controlledDraft === undefined) setOwnDraft(next);
    onDraftChange?.(next);
  };
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // State updates land a render late; a second Enter in the same tick must not send twice.
  const inFlight = useRef(false);
  const attachments = useAttachments();

  const { phase } = state;
  const running = phase === "running";
  const locked = phase === "locked";
  const canQueue = running && spec.queueWhileRunning;
  const canInterrupt = running && spec.interrupt;
  const hasContent = Boolean(draft.trim()) || (spec.attachments && attachments.items.length > 0);
  const pending = sending || Boolean(state.busy);
  const sendable = hasContent && !locked && !pending && (!running || canQueue || canInterrupt);

  const submit = async (interrupt: boolean) => {
    if (inFlight.current || !sendable) return;
    if (running && !interrupt && !canQueue) return;
    if (state.blocked) {
      setError(state.blocked);
      return;
    }
    inFlight.current = true;
    setSending(true);
    setError(null);
    setNote(null);
    try {
      const result = await onSend(draft.trim(), {
        interrupt,
        attachments: spec.attachments ? attachments.payload() : [],
        ...(spec.harnessPicker && harness ? { adapter: harness.adapter, model: harness.model } : {}),
      });
      if (result.ok) {
        setDraft("");
        attachments.clear();
        setNote(result.note ?? null);
      } else setError(result.error);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      inFlight.current = false;
      setSending(false);
    }
  };

  const stop = async () => {
    if (!onStop || stopping) return;
    setStopping(true);
    setError(null);
    try {
      const result = await onStop();
      if (result && !result.ok) setError(result.error);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setStopping(false);
    }
  };

  const mod = isApplePlatform() ? "⌘↵" : "Ctrl+↵";
  const showStop = running && spec.stop && Boolean(onStop);
  const showPrimary = !running || canQueue || !showStop;
  const dropProps = spec.attachments && !locked ? attachments.dropProps : {};

  return (
    <div
      className={["chat-composer", attachments.dragging ? "drop-active" : "", className ?? ""].filter(Boolean).join(" ")}
      data-phase={phase}
      {...dropProps}
    >
      {spec.attachments ? <AttachmentStrip items={attachments.items} onRemove={attachments.remove} /> : null}
      <textarea
        ref={textareaRef}
        aria-label={ariaLabel}
        rows={2}
        value={draft}
        disabled={locked}
        readOnly={pending}
        aria-busy={pending || undefined}
        placeholder={placeholder ?? spec.placeholder[phase]}
        onChange={(event) => {
          setDraft(event.target.value);
          if (error) setError(null);
        }}
        onPaste={spec.attachments ? attachments.onPaste : undefined}
        onKeyDown={(event) => {
          const action = composerKeyAction({
            key: event.key,
            shiftKey: event.shiftKey,
            metaKey: event.metaKey,
            ctrlKey: event.ctrlKey,
            isComposing: event.nativeEvent.isComposing,
            keyCode: event.keyCode,
          });
          if (action !== "send" && action !== "send-now") return;
          event.preventDefault();
          void submit(action === "send-now" && canInterrupt);
        }}
      />
      {spec.attachments ? <AttachmentError message={attachments.error} /> : null}
      <div className="chat-composer-bar">
        {leading}
        {spec.harnessPicker && harness ? <HarnessModelChoice {...harness} disabled={harness.disabled || pending} /> : null}
        <div className="chat-composer-actions">
          {state.status ? <span className="hint chat-composer-status">{state.status}</span> : null}
          {spec.attachments && !locked ? (
            <AttachButton
              inputRef={attachments.inputRef}
              onFiles={(files) => void attachments.add(files)}
              onPick={attachments.openPicker}
            />
          ) : null}
          {trailing}
          {showStop ? (
            <button type="button" className="btn tiny danger" disabled={stopping} onClick={() => void stop()}>
              {stopping ? "Stopping…" : "Stop"}
            </button>
          ) : null}
          {canInterrupt ? (
            <button
              type="button"
              className="btn tiny"
              title={`Stop the current turn and apply this message now (${mod}). Work already done is kept.`}
              disabled={!sendable}
              onClick={() => void submit(true)}
            >
              Send now
            </button>
          ) : null}
          {showPrimary ? (
            <button
              type="button"
              className="btn tiny primary"
              disabled={!sendable || (running && !canQueue) || Boolean(state.blocked)}
              onClick={() => void submit(false)}
            >
              {sending ? "Sending…" : canQueue ? "Queue" : sendLabel}
            </button>
          ) : null}
        </div>
      </div>
      <div className="chat-composer-foot">
        {error ? (
          <span className="error-text" role="alert">
            {error}
          </span>
        ) : note ? (
          <span className="hint" role="status">
            {note}
          </span>
        ) : attachments.dragging ? (
          <span className="hint">Drop images to attach</span>
        ) : null}
        <span className="grow" />
        {!locked ? <span className="hint chat-composer-keys">{composerKeyHint({ interrupt: canInterrupt, queue: canQueue })}</span> : null}
      </div>
    </div>
  );
}
