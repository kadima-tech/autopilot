/*
 * Note text vectors: bodies and titles with the TypeScript answers for the
 * list excerpt and the generated title, so `crates/contracts` is held to the
 * same rules (`src/note-text.ts`).
 */

import { projectNoteExcerpt, projectNoteTitle } from "../src/note-text";

const long = (word: string, times: number) => Array.from({ length: times }, () => word).join(" ");

const BODIES: string[] = [
  "",
  "   ",
  "Plain text note",
  "# Heading\nSome *bold* and _italic_ and ~struck~ text.",
  "> quoted line\n> second quote",
  "- item one\n* item two\n+ item three\n1. first\n2) second\n- [ ] todo\n- [x] done",
  "Use `inline code` and ```\nfenced\ncode\n``` then text",
  "See [the docs](https://example.com) and ![a diagram](img.png) here",
  "### \n\n  \nFinally a real line after blanks",
  "!!! ??? ...\n---\nWords at last",
  "Üñíçødé tëxt — with dashes – and emoji 🚀 in it",
  "数字と漢字のノート",
  "12345 numbers only",
  `${long("lorem", 60)}`,
  `${long("supercalifragilisticexpialidocious", 12)}`,
  `${"x".repeat(300)}`,
  `Ends with punctuation, near the cut ${long("word", 40)}, ; : . - `,
  "Tabs\tand\t\tspaces   collapse\n\nacross   lines",
  `${"🚀".repeat(150)}`,
  "    indented # not a heading\n\t> not quite a quote",
  "**", "_*~", "`x`", "[](empty)", "![]()",
];

export function renderNoteTextVectors(): string {
  const excerpts = BODIES.map((body) => ({ body, excerpt: projectNoteExcerpt(body) }));
  const shortExcerpts = BODIES.slice(0, 8).map((body) => ({ body, max: 12, excerpt: projectNoteExcerpt(body, 12) }));
  const titles = [
    ...BODIES.map((body) => ({ title: "", body })),
    { title: "  Given title  ", body: "ignored" },
    { title: null, body: "# From the body" },
    { title: 42, body: "" },
    { title: "   ", body: "   \n  " },
  ].map((input) => ({ ...input, result: projectNoteTitle(input.title, input.body) }));
  return `${JSON.stringify({ excerpts: [...excerpts, ...shortExcerpts], titles }, null, 2)}\n`;
}
