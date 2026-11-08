/**
 * A small ANSI/VT100 terminal screen.
 *
 * The workbench deliberately does not ship xterm.js: the terminal pty already
 * handles the shell, so the browser only has to render what came out of it and
 * send keystrokes back. This model covers the parts interactive CLIs actually
 * use — CR/LF, cursor addressing, erase, SGR colour and the alternate screen —
 * and leaves the exotic sequences alone.
 *
 * The model is a viewport (`rows` lines) plus a bounded scrollback. Lines are
 * arrays of cells so a cursor move can overwrite a character without reparsing
 * the whole stream; `lineRuns` compresses a line into styled runs for React.
 */

export interface TerminalStyle {
  fg: string | null;
  bg: string | null;
  bold: boolean;
  dim: boolean;
  underline: boolean;
  inverse: boolean;
}

export interface TerminalCell {
  ch: string;
  style: TerminalStyle;
}

export interface TerminalRun {
  text: string;
  style: TerminalStyle;
}

export interface TerminalSize {
  cols: number;
  rows: number;
}

const DEFAULT_COLS = 100;
const DEFAULT_ROWS = 30;
const MAX_SCROLLBACK_LINES = 2_000;

const ANSI_16 = [
  "#1b1d22",
  "#ff6b6b",
  "#7bd88f",
  "#e5c07b",
  "#61afef",
  "#c678dd",
  "#56b6c2",
  "#c8ccd4",
  "#5c6370",
  "#ff8a80",
  "#a5e8b0",
  "#ffd68a",
  "#8cc8ff",
  "#e2a8ff",
  "#8be0ea",
  "#f0f2f5",
];

const EMPTY_STYLE: TerminalStyle = {
  fg: null,
  bg: null,
  bold: false,
  dim: false,
  underline: false,
  inverse: false,
};

function resetStyle(): TerminalStyle {
  return { ...EMPTY_STYLE };
}

function cloneStyle(style: TerminalStyle): TerminalStyle {
  return { ...style };
}

function sameStyle(left: TerminalStyle, right: TerminalStyle): boolean {
  return (
    left.fg === right.fg &&
    left.bg === right.bg &&
    left.bold === right.bold &&
    left.dim === right.dim &&
    left.underline === right.underline &&
    left.inverse === right.inverse
  );
}

/** The 16 base colours plus the 6×6×6 cube and grayscale ramp. */
export function ansiColor(index: number): string | null {
  if (!Number.isFinite(index) || index < 0) return null;
  if (index < 16) return ANSI_16[Math.trunc(index)] ?? null;
  if (index < 232) {
    const value = Math.trunc(index) - 16;
    const steps = [0, 95, 135, 175, 215, 255];
    const red = steps[Math.floor(value / 36)] ?? 0;
    const green = steps[Math.floor((value % 36) / 6)] ?? 0;
    const blue = steps[value % 6] ?? 0;
    return `rgb(${red}, ${green}, ${blue})`;
  }
  if (index < 256) {
    const level = 8 + (Math.trunc(index) - 232) * 10;
    return `rgb(${level}, ${level}, ${level})`;
  }
  return null;
}

/** Keep a measured viewport inside limits a terminal can actually use. */
export function clampTerminalSize(cols: number, rows: number): TerminalSize {
  const safeCols = Number.isFinite(cols) ? Math.trunc(cols) : DEFAULT_COLS;
  const safeRows = Number.isFinite(rows) ? Math.trunc(rows) : DEFAULT_ROWS;
  return {
    cols: Math.min(400, Math.max(20, safeCols)),
    rows: Math.min(200, Math.max(6, safeRows)),
  };
}

/**
 * Estimate the terminal grid from the rendered box.
 *
 * A monospace glyph is close enough to 0.6em in every font the workbench uses;
 * the size is a starting point for the pty, not a promise that follows window
 * resizes (see `TerminalManager`).
 */
export function measureTerminalSize(host: HTMLElement | null): TerminalSize {
  if (!host) return { cols: DEFAULT_COLS, rows: DEFAULT_ROWS };
  const rect = host.getBoundingClientRect();
  const style = window.getComputedStyle(host);
  const fontSize = Number.parseFloat(style.fontSize) || 12;
  const lineHeight = Number.parseFloat(style.lineHeight) || fontSize * 1.45;
  const charWidth = Math.max(5, fontSize * 0.6);
  const cols = Math.floor((rect.width - 28) / charWidth);
  const rows = Math.floor((rect.height - 24) / lineHeight);
  return clampTerminalSize(cols, rows);
}

/** Compress a cell line into runs that share one style. */
export function lineRuns(line: TerminalCell[]): TerminalRun[] {
  const runs: TerminalRun[] = [];
  for (const cell of line) {
    const last = runs[runs.length - 1];
    if (last && sameStyle(last.style, cell.style)) last.text += cell.ch;
    else runs.push({ text: cell.ch, style: cell.style });
  }

  // Trailing blanks are layout, not content. Trim them unless the cell is
  // deliberately painted, in which case the background is meaningful.
  while (runs.length > 0) {
    const last = runs[runs.length - 1]!;
    if (last.style.bg || last.style.inverse) break;
    const trimmed = last.text.replace(/\s+$/, "");
    if (trimmed === last.text) break;
    if (trimmed === "") runs.pop();
    else {
      last.text = trimmed;
      break;
    }
  }
  return runs;
}

export function lineText(line: TerminalCell[]): string {
  return line
    .map((cell) => cell.ch)
    .join("")
    .replace(/\s+$/, "");
}

export class TerminalScreen {
  cols: number;
  rows: number;
  scrollback: TerminalCell[][] = [];
  screen: TerminalCell[][];
  row = 0;
  col = 0;
  style: TerminalStyle = resetStyle();

  private pendingWrap = false;
  private state: "text" | "esc" | "csi" | "osc" | "osc-esc" | "charset" = "text";
  private params = "";
  private saved = { row: 0, col: 0, style: resetStyle() };

  constructor(cols = DEFAULT_COLS, rows = DEFAULT_ROWS) {
    const size = clampTerminalSize(cols, rows);
    this.cols = size.cols;
    this.rows = size.rows;
    this.screen = Array.from({ length: this.rows }, () => this.blankLine());
  }

  /** Reflow the viewport without throwing away the visible content. */
  resize(cols: number, rows: number): void {
    const size = clampTerminalSize(cols, rows);
    if (size.cols === this.cols && size.rows === this.rows) return;

    const previous = this.screen;
    this.cols = size.cols;
    this.rows = size.rows;
    const next: TerminalCell[][] = [];
    for (let index = 0; index < this.rows; index += 1) {
      const source = previous[index];
      const line: TerminalCell[] = source ? source.slice(0, this.cols) : [];
      while (line.length < this.cols) line.push({ ch: " ", style: EMPTY_STYLE });
      next.push(line);
    }
    for (let index = this.rows; index < previous.length; index += 1) {
      const line = previous[index];
      if (line) this.pushHistory(line);
    }
    this.screen = next;
    this.row = Math.min(this.row, this.rows - 1);
    this.col = Math.min(this.col, this.cols - 1);
    this.pendingWrap = false;
  }

  feed(data: string): void {
    for (const ch of data) this.consume(ch);
  }

  allLines(): TerminalCell[][] {
    return [...this.scrollback, ...this.screen];
  }

  plainText(): string {
    const lines = this.allLines().map(lineText);
    while (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
    return lines.join("\n");
  }

  private blankLine(): TerminalCell[] {
    return Array.from({ length: this.cols }, () => ({ ch: " ", style: EMPTY_STYLE }));
  }

  private consume(ch: string): void {
    if (this.state === "text") {
      if (ch === "\x1b") {
        this.state = "esc";
        return;
      }
      this.writeText(ch);
      return;
    }

    if (this.state === "esc") {
      this.state = "text";
      if (ch === "[") {
        this.state = "csi";
        this.params = "";
      } else if (ch === "]" || ch === "P") {
        this.state = "osc";
      } else if (ch === "(" || ch === ")" || ch === "*" || ch === "+") {
        this.state = "charset";
      } else if (ch === "7") {
        this.saved = { row: this.row, col: this.col, style: cloneStyle(this.style) };
      } else if (ch === "8") {
        this.row = this.saved.row;
        this.col = this.saved.col;
        this.style = cloneStyle(this.saved.style);
      } else if (ch === "D") {
        this.lineFeed();
      } else if (ch === "E") {
        this.col = 0;
        this.lineFeed();
      } else if (ch === "M") {
        this.reverseIndex();
      } else if (ch === "c") {
        this.reset();
      }
      return;
    }

    if (this.state === "charset") {
      this.state = "text";
      return;
    }

    if (this.state === "csi") {
      if (
        (ch >= "0" && ch <= "9") ||
        ch === ";" ||
        ch === "?" ||
        ch === ">" ||
        ch === "<" ||
        ch === "!" ||
        ch === ":" ||
        ch === " "
      ) {
        this.params += ch;
        return;
      }
      this.state = "text";
      this.applyCsi(ch);
      return;
    }

    if (this.state === "osc") {
      if (ch === "\x07") this.state = "text";
      else if (ch === "\x1b") this.state = "osc-esc";
      return;
    }

    // OSC and DCS may end with ESC \ rather than BEL.
    this.state = ch === "\\" ? "text" : "osc";
  }

  private writeText(ch: string): void {
    if (ch === "\r") {
      this.col = 0;
      this.pendingWrap = false;
      return;
    }
    if (ch === "\n") {
      this.lineFeed();
      this.pendingWrap = false;
      return;
    }
    if (ch === "\b") {
      if (this.col > 0) this.col -= 1;
      this.pendingWrap = false;
      return;
    }
    if (ch === "\t") {
      this.col = Math.min(this.cols - 1, (Math.floor(this.col / 8) + 1) * 8);
      this.pendingWrap = false;
      return;
    }
    if (ch === "\x07" || ch === "\x00" || ch === "\x0e" || ch === "\x0f" || ch === "\x7f") return;
    if (ch < " ") return;

    if (this.pendingWrap) {
      this.col = 0;
      this.lineFeed();
      this.pendingWrap = false;
    }

    this.screen[this.row]![this.col] = { ch, style: cloneStyle(this.style) };
    if (this.col >= this.cols - 1) this.pendingWrap = true;
    else this.col += 1;
  }

  private lineFeed(): void {
    if (this.row >= this.rows - 1) this.scrollUp();
    else this.row += 1;
  }

  private scrollUp(): void {
    const top = this.screen.shift();
    if (top) this.pushHistory(top);
    this.screen.push(this.blankLine());
  }

  private reverseIndex(): void {
    if (this.row > 0) {
      this.row -= 1;
      return;
    }
    this.screen.pop();
    this.screen.unshift(this.blankLine());
  }

  private pushHistory(line: TerminalCell[]): void {
    this.scrollback.push(line);
    if (this.scrollback.length > MAX_SCROLLBACK_LINES) {
      this.scrollback.splice(0, this.scrollback.length - MAX_SCROLLBACK_LINES);
    }
  }

  private cursorTo(row: number, col: number): void {
    this.row = Math.min(this.rows - 1, Math.max(0, row));
    this.col = Math.min(this.cols - 1, Math.max(0, col));
    this.pendingWrap = false;
  }

  private applyCsi(final: string): void {
    const raw = this.params;
    const privateMode = raw.startsWith("?") || raw.startsWith(">") || raw.startsWith("<") || raw.startsWith("!");
    const body = privateMode ? raw.slice(1) : raw;
    const params: number[] =
      body === "" ? [] : body.split(";").map((part) => (part === "" ? 0 : Number(part)));
    const first = Number.isFinite(params[0]) ? (params[0] as number) : 0;

    switch (final) {
      case "m":
        this.applySgr(params.length > 0 ? params : [0]);
        return;
      case "K":
        this.eraseLine(first);
        return;
      case "J":
        this.eraseDisplay(first);
        return;
      case "H":
      case "f":
        this.cursorTo((params[0] ?? 1) - 1, (params[1] ?? 1) - 1);
        return;
      case "A":
        this.cursorTo(this.row - Math.max(1, first), this.col);
        return;
      case "B":
        this.cursorTo(this.row + Math.max(1, first), this.col);
        return;
      case "C":
        this.cursorTo(this.row, this.col + Math.max(1, first));
        return;
      case "D":
        this.cursorTo(this.row, this.col - Math.max(1, first));
        return;
      case "G":
        this.cursorTo(this.row, Math.max(0, (params[0] ?? 1) - 1));
        return;
      case "d":
        this.cursorTo(Math.max(0, (params[0] ?? 1) - 1), this.col);
        return;
      case "s":
        this.saved = { row: this.row, col: this.col, style: cloneStyle(this.style) };
        return;
      case "u":
        this.row = Math.min(this.saved.row, this.rows - 1);
        this.col = Math.min(this.saved.col, this.cols - 1);
        this.style = cloneStyle(this.saved.style);
        return;
      case "h":
      case "l":
        if (privateMode && (params.includes(1049) || params.includes(47))) this.reset();
        return;
      case "P":
        this.deleteChars(Math.max(1, first));
        return;
      case "@":
        this.insertChars(Math.max(1, first));
        return;
      case "X":
        this.eraseChars(Math.max(1, first));
        return;
      default:
        return;
    }
  }

  private eraseLine(mode: number): void {
    const line = this.screen[this.row]!;
    if (mode === 2) {
      for (let index = 0; index < this.cols; index += 1) line[index] = { ch: " ", style: EMPTY_STYLE };
      return;
    }
    if (mode === 1) {
      for (let index = 0; index <= this.col && index < this.cols; index += 1) {
        line[index] = { ch: " ", style: EMPTY_STYLE };
      }
      return;
    }
    for (let index = this.col; index < this.cols; index += 1) line[index] = { ch: " ", style: EMPTY_STYLE };
  }

  private eraseDisplay(mode: number): void {
    if (mode === 3) {
      this.scrollback = [];
      return;
    }
    if (mode === 2) {
      this.screen = Array.from({ length: this.rows }, () => this.blankLine());
      return;
    }
    if (mode === 1) {
      for (let index = 0; index < this.row; index += 1) this.screen[index] = this.blankLine();
      this.eraseLine(1);
      return;
    }
    this.eraseLine(0);
    for (let index = this.row + 1; index < this.rows; index += 1) this.screen[index] = this.blankLine();
  }

  private deleteChars(count: number): void {
    const line = this.screen[this.row]!;
    line.splice(this.col, count);
    while (line.length < this.cols) line.push({ ch: " ", style: EMPTY_STYLE });
  }

  private insertChars(count: number): void {
    const line = this.screen[this.row]!;
    const blanks = Array.from({ length: count }, () => ({ ch: " ", style: EMPTY_STYLE }));
    line.splice(this.col, 0, ...blanks);
    line.length = this.cols;
  }

  private eraseChars(count: number): void {
    const line = this.screen[this.row]!;
    for (let index = this.col; index < this.col + count && index < this.cols; index += 1) {
      line[index] = { ch: " ", style: EMPTY_STYLE };
    }
  }

  private applySgr(params: number[]): void {
    for (let index = 0; index < params.length; index += 1) {
      const code = params[index]!;
      if (code === 0) this.style = resetStyle();
      else if (code === 1) this.style.bold = true;
      else if (code === 2) this.style.dim = true;
      else if (code === 4) this.style.underline = true;
      else if (code === 7) this.style.inverse = true;
      else if (code === 22) {
        this.style.bold = false;
        this.style.dim = false;
      } else if (code === 24) this.style.underline = false;
      else if (code === 27) this.style.inverse = false;
      else if (code >= 30 && code <= 37) this.style.fg = ANSI_16[code - 30] ?? null;
      else if (code === 39) this.style.fg = null;
      else if (code >= 40 && code <= 47) this.style.bg = ANSI_16[code - 40] ?? null;
      else if (code === 49) this.style.bg = null;
      else if (code >= 90 && code <= 97) this.style.fg = ANSI_16[code - 90 + 8] ?? null;
      else if (code >= 100 && code <= 107) this.style.bg = ANSI_16[code - 100 + 8] ?? null;
      else if (code === 38 || code === 48) {
        const isForeground = code === 38;
        const mode = params[index + 1];
        if (mode === 5) {
          const color = ansiColor(params[index + 2] ?? -1);
          if (color) {
            if (isForeground) this.style.fg = color;
            else this.style.bg = color;
          }
          index += 2;
        } else if (mode === 2) {
          const red = params[index + 2] ?? 0;
          const green = params[index + 3] ?? 0;
          const blue = params[index + 4] ?? 0;
          const color = `rgb(${red}, ${green}, ${blue})`;
          if (isForeground) this.style.fg = color;
          else this.style.bg = color;
          index += 4;
        }
      }
    }
  }

  private reset(): void {
    this.screen = Array.from({ length: this.rows }, () => this.blankLine());
    this.row = 0;
    this.col = 0;
    this.pendingWrap = false;
    this.style = resetStyle();
  }
}

/**
 * Translate one keydown into the bytes a shell expects.
 *
 * Printable characters are intentionally absent: the hidden textarea produces
 * them through `input`, which keeps IME and keyboard layouts working.
 */
export function keyToBytes(
  event: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">,
): string | null {
  if (event.metaKey) return null;

  if (event.ctrlKey && !event.altKey) {
    if (event.key === " " || event.key === "Spacebar") return "\x00";
    if (/^[a-zA-Z]$/.test(event.key)) {
      return String.fromCharCode(event.key.toUpperCase().charCodeAt(0) - 64);
    }
    if (event.key === "[") return "\x1b";
    if (event.key === "\\") return "\x1c";
    if (event.key === "]") return "\x1d";
    if (event.key === "^") return "\x1e";
    if (event.key === "_") return "\x1f";
    if (event.key === "?") return "\x7f";
  }

  switch (event.key) {
    case "Enter":
      return "\r";
    case "Backspace":
      return "\x7f";
    case "Tab":
      return event.shiftKey ? "\x1b[Z" : "\t";
    case "Escape":
      return "\x1b";
    case "ArrowUp":
      return "\x1b[A";
    case "ArrowDown":
      return "\x1b[B";
    case "ArrowRight":
      return "\x1b[C";
    case "ArrowLeft":
      return "\x1b[D";
    case "Home":
      return "\x1b[H";
    case "End":
      return "\x1b[F";
    case "PageUp":
      return "\x1b[5~";
    case "PageDown":
      return "\x1b[6~";
    case "Insert":
      return "\x1b[2~";
    case "Delete":
      return "\x1b[3~";
    default:
      return null;
  }
}
