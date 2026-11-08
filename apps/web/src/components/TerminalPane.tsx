import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type ClipboardEvent,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import type { TerminalView } from "@autopilot/contracts";
import { createTerminal, deleteTerminal, fetchTerminals, postTerminalInput } from "../lib/api";
import { copyText } from "../lib/clipboard";
import {
  keyToBytes,
  lineRuns,
  measureTerminalSize,
  TerminalScreen,
  type TerminalStyle,
} from "../lib/terminal";
import * as I from "./icons";

/**
 * One or more shells attached to the selected workstream.
 *
 * The pane only mounts while the Terminal tab is selected, but the shells are
 * owned by the API: switching tabs closes the output stream and the next visit
 * replays the same process's recent scrollback.
 */
export function TerminalPane({ workstreamId }: { workstreamId: string }) {
  const [terminals, setTerminals] = useState<TerminalView[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const screenRef = useRef<TerminalScreen | null>(null);
  const bootstrapped = useRef(false);
  const generation = useRef(0);
  const workstreamRef = useRef(workstreamId);
  workstreamRef.current = workstreamId;

  const load = useCallback(async () => {
    const run = (generation.current += 1);
    const result = await fetchTerminals(workstreamId);
    if (run !== generation.current) return;
    if (!result.ok) {
      setError(result.error ?? "Could not list terminals.");
      setLoading(false);
      return;
    }
    setError(null);
    setTerminals(result.terminals);
    setActiveId((current) =>
      current && result.terminals.some((terminal) => terminal.id === current)
        ? current
        : result.terminals[0]?.id ?? null,
    );
    setLoading(false);
  }, [workstreamId]);

  const openTerminal = useCallback(async () => {
    setError(null);
    // Measure before creating: the pty's `stty` runs once at spawn time.
    const size = measureTerminalSize(stageRef.current);
    const startedFor = workstreamId;
    const result = await createTerminal(workstreamId, size);
    // The selection can change while the POST is in flight; that shell belongs
    // to the previous workspace, not this pane.
    if (startedFor !== workstreamRef.current) return;
    if (!result.ok || !result.terminal) {
      setError(result.error ?? "Could not start a terminal.");
      return;
    }
    const terminal = result.terminal;
    setTerminals((current) => [...current, terminal]);
    setActiveId(terminal.id);
  }, [workstreamId]);

  useEffect(() => {
    generation.current += 1;
    bootstrapped.current = false;
    setTerminals([]);
    setActiveId(null);
    setError(null);
    setLoading(true);
    void load();
  }, [load]);

  // Opening the tab is the user's request for a shell; start one on first use.
  useEffect(() => {
    if (loading || error || bootstrapped.current) return;
    bootstrapped.current = true;
    if (terminals.length === 0) void openTerminal();
  }, [loading, error, terminals.length, openTerminal]);

  const close = useCallback(
    async (id: string) => {
      const result = await deleteTerminal(id);
      if (!result.ok) {
        setError(result.error ?? "Could not close the terminal.");
        return;
      }
      const remaining = terminals.filter((terminal) => terminal.id !== id);
      setTerminals(remaining);
      setActiveId((current) => (current === id ? remaining[0]?.id ?? null : current));
    },
    [terminals],
  );

  const copy = useCallback(async () => {
    const text = screenRef.current?.plainText() ?? "";
    if (text.trim()) await copyText(text);
  }, []);

  const active = terminals.find((terminal) => terminal.id === activeId) ?? null;

  return (
    <div className="terminal-pane">
      <div className="terminal-tabs" role="tablist" aria-label="Terminals">
        {terminals.map((terminal) => (
          <div key={terminal.id} className="terminal-tab" data-active={terminal.id === activeId}>
            <button
              type="button"
              className="terminal-tab-name"
              role="tab"
              aria-selected={terminal.id === activeId}
              title={terminal.cwd}
              onClick={() => {
                setActiveId(terminal.id);
                void load();
              }}
            >
              <span className="terminal-dot" data-status={terminal.status} />
              {terminal.name}
            </button>
            <button
              type="button"
              className="terminal-tab-close"
              title="Close terminal"
              aria-label={`Close ${terminal.name}`}
              onClick={() => void close(terminal.id)}
            >
              <I.IconX size={11} />
            </button>
          </div>
        ))}
        <button
          type="button"
          className="terminal-new"
          title="New terminal"
          aria-label="New terminal"
          onClick={() => void openTerminal()}
        >
          <I.IconPlus size={12} />
        </button>
        <span className="grow" />
        <button type="button" className="terminal-action" title="Copy this terminal's output" onClick={() => void copy()}>
          Copy
        </button>
      </div>

      {error && <div className="terminal-notice terminal-error">{error}</div>}

      <div className="terminal-stage" ref={stageRef}>
        {active ? (
          <TerminalViewport key={active.id} terminal={active} screenRef={screenRef} onExit={load} />
        ) : (
          <div className="terminal-notice">
            {loading ? "Loading terminals…" : "No terminal is open in this workspace."}
          </div>
        )}
      </div>
    </div>
  );
}

function TerminalViewport({
  terminal,
  screenRef,
  onExit,
}: {
  terminal: TerminalView;
  screenRef: { current: TerminalScreen | null };
  onExit: () => void;
}) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const exitRef = useRef(onExit);
  exitRef.current = onExit;

  const [status, setStatus] = useState(terminal.status);
  const [version, setVersion] = useState(0);
  const [screen] = useState(() => new TerminalScreen(terminal.cols, terminal.rows));
  const frame = useRef(0);
  const stickToBottom = useRef(true);

  useEffect(() => {
    screenRef.current = screen;

    const schedule = () => {
      if (frame.current) return;
      frame.current = requestAnimationFrame(() => {
        frame.current = 0;
        setVersion((value) => value + 1);
      });
    };

    // Output arrives as SSE, the same transport as the event log; input is
    // POSTed separately so a dropped stream cannot swallow a keystroke.
    const source = new EventSource(`/api/terminals/${encodeURIComponent(terminal.id)}/output`);
    source.onmessage = (event) => {
      let message: { type?: string; data?: string; terminal?: TerminalView };
      try {
        message = JSON.parse(String(event.data));
      } catch {
        return;
      }
      if (message.type === "snapshot") {
        if (typeof message.data === "string" && message.data) screen.feed(message.data);
        if (message.terminal) setStatus(message.terminal.status);
        schedule();
      } else if (message.type === "output" && typeof message.data === "string") {
        screen.feed(message.data);
        schedule();
      } else if (message.type === "exit") {
        setStatus("exited");
        schedule();
        source.close();
        exitRef.current();
      }
    };
    source.onerror = () => {
      // EventSource retries on its own; a local endpoint that fails means the
      // shell is gone, so stop retrying and report the state.
      source.close();
      setStatus("exited");
    };

    inputRef.current?.focus({ preventScroll: true });

    return () => {
      source.close();
      if (frame.current) cancelAnimationFrame(frame.current);
      frame.current = 0;
      if (screenRef.current === screen) screenRef.current = null;
    };
  }, [screen, screenRef, terminal.id]);

  useLayoutEffect(() => {
    const node = scrollRef.current;
    if (node && stickToBottom.current) node.scrollTop = node.scrollHeight;
  }, [version]);

  const lines = useMemo(() => {
    const all = screen.allLines();
    const visible = all.slice(Math.max(0, all.length - 800));
    return visible.map((line) => lineRuns(line));
  }, [screen, version]);

  const pendingInput = useRef("");
  const flushTimer = useRef(0);

  const flushInput = () => {
    flushTimer.current = 0;
    const data = pendingInput.current;
    pendingInput.current = "";
    if (data) void postTerminalInput(terminal.id, data);
  };

  const send = (data: string | null | undefined) => {
    if (!data) return;
    pendingInput.current += data;
    if (!flushTimer.current) flushTimer.current = window.setTimeout(flushInput, 8);
  };

  // A tab switch unmounts the viewport; do not let the last few keystrokes die
  // with it.
  useEffect(
    () => () => {
      if (flushTimer.current) {
        clearTimeout(flushTimer.current);
        flushTimer.current = 0;
      }
      if (pendingInput.current) {
        void postTerminalInput(terminal.id, pendingInput.current);
        pendingInput.current = "";
      }
    },
    [terminal.id],
  );

  const onKeyDown = (event: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    if (event.nativeEvent.isComposing) return;
    // Let the platform paste; printable characters otherwise arrive through
    // the textarea's input event, which keeps IME and layouts intact.
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "v") return;

    const bytes = keyToBytes(event);
    if (bytes) {
      event.preventDefault();
      send(bytes);
      return;
    }
    if (event.altKey && !event.ctrlKey && !event.metaKey && event.key.length === 1) {
      event.preventDefault();
      send(`\x1b${event.key}`);
    }
  };

  const onInput = (event: ChangeEvent<HTMLTextAreaElement>) => {
    const value = event.target.value;
    if (value) send(value);
    event.target.value = "";
  };

  const onPaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const text = event.clipboardData.getData("text");
    if (!text) return;
    event.preventDefault();
    send(text.replace(/\r\n/g, "\r"));
  };

  return (
    <div
      className="terminal-viewport"
      onMouseUp={() => {
        // Clicking the output should put the caret back without stealing a
        // deliberate text selection the user is about to copy.
        const selection = window.getSelection();
        if (selection && selection.toString()) return;
        inputRef.current?.focus({ preventScroll: true });
      }}
    >
      <div
        className="terminal-output"
        ref={scrollRef}
        onScroll={() => {
          const node = scrollRef.current;
          if (!node) return;
          stickToBottom.current = node.scrollHeight - node.scrollTop - node.clientHeight < 24;
        }}
      >
        {lines.map((runs, index) => (
          <div className="terminal-line" key={index}>
            {runs.length === 0
              ? "\u00a0"
              : runs.map((run, runIndex) => (
                  <span key={runIndex} style={styleFor(run.style)}>
                    {run.text}
                  </span>
                ))}
          </div>
        ))}
      </div>

      <textarea
        ref={inputRef}
        className="terminal-input"
        defaultValue=""
        onChange={onInput}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
        aria-label={`${terminal.name} input`}
        autoCapitalize="off"
        autoCorrect="off"
        autoComplete="off"
        spellCheck={false}
      />

      {status === "exited" && <div className="terminal-exited">Exited</div>}
    </div>
  );
}

function styleFor(style: TerminalStyle): CSSProperties {
  const css: CSSProperties = {};
  if (style.inverse) {
    css.color = style.bg ?? "#0c0d0f";
    css.background = style.fg ?? "#c8ccd4";
  } else {
    if (style.fg) css.color = style.fg;
    if (style.bg) css.background = style.bg;
  }
  if (style.bold) css.fontWeight = 600;
  if (style.dim) css.opacity = 0.65;
  if (style.underline) css.textDecoration = "underline";
  return css;
}
