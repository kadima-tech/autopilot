/**
 * Clipboard shortcuts for the workbench window.
 *
 * On macOS, Copy/Cut/Paste/Select All are application-menu commands, not
 * ordinary key handling: the system matches the keystroke against the Edit
 * menu and only then sends the command to the focused text control. The
 * Autopilot desktop window is built without an Edit menu, so Cmd+C and Cmd+V
 * reach the renderer as plain keydown events and nothing happens — in the
 * activity log, in the composer, and in every dialog's text fields.
 *
 * This installs a renderer-side fallback for exactly that case. It is designed
 * to be invisible when the platform already does the right thing: a real
 * copy/cut/paste event cancels the fallback for that keystroke, so a browser
 * (or a desktop build that grows an Edit menu later) keeps its native
 * behaviour, and only a window that receives the key without an action takes
 * the fallback path. Adding `{ role: "editMenu" }` to the desktop application
 * menu remains the right complement; once that exists, this code is dormant.
 */

type TextControl = HTMLInputElement | HTMLTextAreaElement;
type Editable = TextControl | HTMLElement;

const TEXT_INPUT_TYPES = new Set([
  "text",
  "search",
  "url",
  "tel",
  "email",
  "password",
  "number",
]);

let teardown: (() => void) | null = null;

function isTextControl(node: Element | null): node is TextControl {
  if (node instanceof HTMLTextAreaElement) return true;
  if (!(node instanceof HTMLInputElement)) return false;
  return TEXT_INPUT_TYPES.has(node.type.toLowerCase());
}

/** The focused editable node, or null when focus is on chrome/an activity row. */
function focusedEditable(): Editable | null {
  const active = document.activeElement;
  if (isTextControl(active)) return active;
  if (active instanceof HTMLElement && active.isContentEditable) return active;
  return null;
}

function selectedInControl(control: TextControl): string {
  const { start, end } = selectionRange(control);
  return end > start ? control.value.slice(start, end) : "";
}

/**
 * Text controls expose a caret; number/range/date inputs do not, and calling
 * selection APIs on them throws. Treat those as a caret at the end so paste
 * still works without taking the whole handler down.
 */
function selectionRange(control: TextControl): { start: number; end: number } {
  try {
    const start = control.selectionStart;
    const end = control.selectionEnd;
    if (typeof start === "number" && typeof end === "number") return { start, end };
  } catch {
    /* no selection model */
  }
  return { start: control.value.length, end: control.value.length };
}

function canSelect(control: TextControl): boolean {
  try {
    return typeof control.selectionStart === "number";
  } catch {
    return false;
  }
}

function setCaret(control: TextControl, position: number): void {
  try {
    control.setSelectionRange(position, position);
  } catch {
    /* the input type has no caret to place */
  }
}

function selectedInDocument(): string {
  return window.getSelection()?.toString() ?? "";
}

/** The text the user currently has selected, wherever it lives. */
function selectedText(control: Editable | null): string {
  if (isTextControl(control)) return selectedInControl(control);
  return selectedInDocument();
}

function setNativeValue(control: TextControl, value: string): void {
  // React tracks the value through the prototype setter. Calling it directly
  // updates the DOM without React immediately overwriting it, and the input
  // event below lets React read the new value.
  const prototype = control instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(prototype, "value")?.set;
  if (setter) setter.call(control, value);
  else control.value = value;
}

function dispatchInput(control: TextControl, inputType: string, data: string | null): void {
  control.dispatchEvent(new InputEvent("input", { bubbles: true, inputType, data }));
}

/** Replace the current selection in a text field, keeping the caret sensible. */
function replaceSelection(control: TextControl, text: string): void {
  control.focus({ preventScroll: true });
  const { start, end } = selectionRange(control);

  // execCommand preserves the field's undo history and produces the native
  // input event React already listens for. Use it when the platform supports
  // it, and fall back to an explicit value update otherwise.
  try {
    if (document.execCommand("insertText", false, text)) return;
  } catch {
    /* fall through to the manual path */
  }

  const next = control.value.slice(0, start) + text + control.value.slice(end);
  setNativeValue(control, next);
  setCaret(control, start + text.length);
  dispatchInput(control, "insertFromPaste", text);
}

function deleteSelection(control: TextControl): void {
  control.focus({ preventScroll: true });
  const { start, end } = selectionRange(control);
  if (end <= start) return;

  try {
    if (document.execCommand("delete")) return;
  } catch {
    /* fall through to the manual path */
  }

  setNativeValue(control, control.value.slice(0, start) + control.value.slice(end));
  setCaret(control, start);
  dispatchInput(control, "deleteByCut", null);
}

/** Clipboard write that works even when the async Clipboard API is unavailable. */
async function writeClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    /* permission denied or no secure context — use the legacy path */
  }
  return legacyCopy(text);
}

/** Public copy used by buttons that are not focused text controls. */
export async function copyText(text: string): Promise<boolean> {
  return writeClipboard(text);
}

function legacyCopy(text: string): boolean {
  const active = document.activeElement;
  const activeSelection =
    isTextControl(active) && canSelect(active)
      ? {
          ...selectionRange(active),
          direction: active.selectionDirection ?? "none",
        }
      : null;
  const selection = window.getSelection();
  const ranges: Range[] = [];
  if (selection) {
    for (let index = 0; index < selection.rangeCount; index += 1) {
      ranges.push(selection.getRangeAt(index).cloneRange());
    }
  }

  const scratch = document.createElement("textarea");
  scratch.value = text;
  scratch.setAttribute("readonly", "");
  scratch.setAttribute("aria-hidden", "true");
  scratch.style.position = "fixed";
  scratch.style.top = "-1000px";
  scratch.style.left = "-1000px";
  scratch.style.opacity = "0";
  document.body.append(scratch);
  scratch.select();

  let copied = false;
  try {
    copied = document.execCommand("copy");
  } catch {
    copied = false;
  }
  scratch.remove();

  // put focus, the caret and the visible selection back where they were
  if (active instanceof HTMLElement && active.isConnected) {
    active.focus({ preventScroll: true });
    if (activeSelection && isTextControl(active)) {
      try {
        active.setSelectionRange(activeSelection.start, activeSelection.end, activeSelection.direction);
      } catch {
        /* the active element no longer exposes a selection */
      }
    }
  }
  if (selection) {
    selection.removeAllRanges();
    for (const range of ranges) selection.addRange(range);
  }
  return copied;
}

async function readClipboard(): Promise<string | null> {
  try {
    if (navigator.clipboard?.readText) return await navigator.clipboard.readText();
  } catch {
    /* denied; nothing else can read the system clipboard from here */
  }
  return null;
}

function insertIntoEditable(editable: Editable, text: string): void {
  if (isTextControl(editable)) {
    replaceSelection(editable, text);
    return;
  }
  editable.focus({ preventScroll: true });
  try {
    document.execCommand("insertText", false, text);
  } catch {
    /* contenteditable is best-effort; the browser may block the command */
  }
}

function selectEverything(editable: Editable): void {
  if (isTextControl(editable)) {
    try {
      editable.select();
    } catch {
      /* input types without a text selection model */
    }
    return;
  }
  try {
    document.execCommand("selectAll");
  } catch {
    /* ignore */
  }
}

export function installClipboardShortcuts(): () => void {
  if (teardown) return teardown;

  // A native copy/cut/paste event means the platform handled the keystroke.
  // Remember it so the deferred fallback below can step aside.
  let handledNatively = false;
  let keySequence = 0;
  const markNative = () => {
    handledNatively = true;
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing) return;
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) return;

    // `key` follows the active layout (so Cmd+C is not "c" on a Cyrillic
    // layout), while `code` is the physical key. Accept either so the shortcuts
    // behave like native menu key equivalents and like a physical shortcut.
    const key = (["a", "c", "x", "v"] as const).find(
      (letter) => event.key.toLowerCase() === letter || event.code === `Key${letter.toUpperCase()}`,
    );
    if (!key) return;

    const editable = focusedEditable();

    if (key === "a") {
      // Select All is not a text-entry-only shortcut: it should also select the
      // activity log so it can be copied. Only intervene when the window would
      // otherwise do nothing (a missing Edit menu).
      event.preventDefault();
      if (editable) selectEverything(editable);
      else {
        try {
          if (document.execCommand("selectAll")) return;
        } catch {
          /* fall back to an explicit range below */
        }
        const selection = window.getSelection();
        if (selection) {
          const range = document.createRange();
          range.selectNodeContents(document.body);
          selection.removeAllRanges();
          selection.addRange(range);
        }
      }
      return;
    }

    if (key === "v") {
      // Do not prompt for clipboard access when there is nowhere to paste.
      if (!editable) return;
    } else if (!selectedText(editable)) {
      return;
    }

    handledNatively = false;
    const sequence = ++keySequence;
    const isPaste = key === "v";
    const copyKey: "c" | "x" = key === "x" ? "x" : "c";
    window.setTimeout(() => {
      if (handledNatively || sequence !== keySequence) return;
      if (isPaste) void pasteFallback(editable);
      else void copyFallback(copyKey, editable);
    }, 0);
  };

  const copyFallback = async (key: "c" | "x", editable: Editable | null): Promise<void> => {
    const text = selectedText(editable);
    if (!text) return;
    if (!(await writeClipboard(text))) return;
    if (key === "x" && editable) {
      if (isTextControl(editable)) deleteSelection(editable);
      else {
        try {
          document.execCommand("delete");
        } catch {
          /* ignore */
        }
      }
    }
  };

  const pasteFallback = async (editable: Editable | null): Promise<void> => {
    if (!editable) return;
    const text = await readClipboard();
    if (!text) return;
    // The user may have clicked elsewhere while the clipboard read resolved.
    if (!editable.isConnected || document.activeElement !== editable) return;
    insertIntoEditable(editable, text);
  };

  const onCopy = () => markNative();
  const onCut = () => markNative();
  const onPaste = () => markNative();

  document.addEventListener("keydown", onKeyDown, true);
  document.addEventListener("copy", onCopy, true);
  document.addEventListener("cut", onCut, true);
  document.addEventListener("paste", onPaste, true);

  const dispose = () => {
    document.removeEventListener("keydown", onKeyDown, true);
    document.removeEventListener("copy", onCopy, true);
    document.removeEventListener("cut", onCut, true);
    document.removeEventListener("paste", onPaste, true);
    teardown = null;
  };
  teardown = dispose;
  return dispose;
}
