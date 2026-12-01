/**
 * The text rules of a project note: the one-line excerpt a list shows and the
 * title a note without one is given. The Rust port (`crates/contracts/src/note_text.rs`)
 * is held to these by `fixtures/note-text.json` (`scripts/note-text-vectors.ts`),
 * so a change here regenerates it.
 */

import { PROJECT_NOTE_EXCERPT_LENGTH } from "./index";

/** Strip Markdown markers line by line; line breaks are kept. */
function plainMarkdown(text: string): string {
  return String(text ?? "")
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/^[ \t]*#{1,6}[ \t]+/gm, "")
    .replace(/^[ \t]*>[ \t]?/gm, "")
    .replace(/^[ \t]*([-*+]|\d+[.)])[ \t]+(\[[ xX]\][ \t]+)?/gm, "")
    .replace(/[*_~]/g, "");
}

/**
 * The first `end` UTF-16 units of `text`, one fewer when the cut would split a
 * surrogate pair: half an emoji is not text, and a strict JSON reader (the
 * native app's) refuses a string that holds one.
 */
function head(text: string, end: number): string {
  const code = text.charCodeAt(end - 1);
  return text.slice(0, code >= 0xd800 && code <= 0xdbff ? end - 1 : end);
}

/** Cut one line to `max` characters, at a word boundary when one is near. */
function clip(line: string, max: number): string {
  if (line.length <= max) return line;
  const cut = head(line, Math.max(0, max - 1));
  const space = cut.lastIndexOf(" ");
  return `${(space >= max / 2 ? cut.slice(0, space) : cut).replace(/[\s,;:.-]+$/, "")}…`;
}

/** Collapse Markdown-ish text into one readable line without shipping the body. */
export function projectNoteExcerpt(body: string, max = PROJECT_NOTE_EXCERPT_LENGTH): string {
  const plain = plainMarkdown(body).replace(/\s+/g, " ").trim();
  if (plain.length <= max) return plain;
  return `${head(plain, Math.max(0, max - 1)).trimEnd()}…`;
}

/** What a note with no title and no readable text is called. */
export const UNTITLED_NOTE = "Untitled note";
/** A generated title stays short enough to scan in a list. */
export const GENERATED_NOTE_TITLE_LENGTH = 80;

/**
 * The title a note is stored with: the one given, else one generated from the
 * body's first readable line. Every note write goes through this, so a note
 * always has a title to list, search and name its breakout after.
 */
export function projectNoteTitle(title: unknown, body: unknown): string {
  const given = String(title ?? "").trim();
  if (given) return given;
  const line = plainMarkdown(String(body ?? ""))
    .split("\n")
    .map((part) => part.replace(/\s+/g, " ").trim())
    .find((part) => /[\p{L}\p{N}]/u.test(part));
  return line ? clip(line, GENERATED_NOTE_TITLE_LENGTH) : UNTITLED_NOTE;
}

