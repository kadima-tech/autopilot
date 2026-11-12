import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Markdown } from "../src/components/Markdown";

function render(text: string): string {
  return renderToStaticMarkup(createElement(Markdown, { text }));
}

test("tables render a header, body and per-column alignment", () => {
  const html = render(
    "| Left | Center | Right |\n| :--- | :---: | ---: |\n| **a** | `b` | [c](https://example.com/) |\n| d | e | f |",
  );
  assert.match(html, /<table>/);
  assert.match(html, /<th style="text-align:left">Left<\/th>/);
  assert.match(html, /<th style="text-align:center">Center<\/th>/);
  assert.match(html, /<th style="text-align:right">Right<\/th>/);
  assert.match(html, /<td style="text-align:left"><strong>a<\/strong><\/td>/);
  assert.match(html, /<td style="text-align:center"><code class="inline-code">b<\/code><\/td>/);
  assert.match(html, /<td style="text-align:right"><a href="https:\/\/example.com\/" target="_blank" rel="noreferrer">c<\/a><\/td>/);
  assert.match(html, /<td style="text-align:right">f<\/td>/);
});

test("tables accept one or more delimiter dashes, like GFM", () => {
  const html = render("| A | B |\n| - | :-: |\n| 1 | 2 |");
  assert.match(html, /<table>/);
  assert.match(html, /<th style="text-align:center">B<\/th>/);
});

test("headings, nested lists, quotes, rules, emphasis, links and code render", () => {
  const html = render(
    [
      "# Title",
      "",
      "## Sub",
      "",
      "1. first",
      "   - bullet **bold**",
      "2. second",
      "",
      "- top",
      "  - nested",
      "",
      "> quote",
      "",
      "---",
      "",
      "`inline` *em* **strong** ~~gone~~ [ok](https://x.dev)",
      "",
      "line one",
      "line two",
      "",
      "```ts",
      "const x = 1;",
      "```",
    ].join("\n"),
  );
  assert.match(html, /<h1>Title<\/h1>/);
  assert.match(html, /<h2>Sub<\/h2>/);
  assert.match(html, /<ol class="md-list"><li style="margin-left:0">first<ul class="md-list"><li style="margin-left:0">bullet <strong>bold<\/strong><\/li><\/ul><\/li><li style="margin-left:0">second<\/li><\/ol>/);
  assert.match(html, /<ul class="md-list"><li style="margin-left:0">top<ul class="md-list"><li style="margin-left:0">nested<\/li><\/ul><\/li><\/ul>/);
  assert.match(html, /<blockquote><p>quote<\/p><\/blockquote>/);
  assert.match(html, /<hr\/>/);
  assert.match(html, /<code class="inline-code">inline<\/code>/);
  assert.match(html, /<em>em<\/em>/);
  assert.match(html, /<strong>strong<\/strong>/);
  assert.match(html, /<del>gone<\/del>/);
  assert.match(html, /<a href="https:\/\/x.dev" target="_blank" rel="noreferrer">ok<\/a>/);
  assert.match(html, /line one\nline two/);
  assert.match(html, /<pre class="md-pre"><code class="language-ts">const x = 1;<\/code><\/pre>/);
});

test("raw HTML stays text, unsafe schemes are not links and fenced code is not evaluated", () => {
  const html = render(
    [
      "<script>alert(1)</script>",
      "",
      "<img src=x onerror=alert(1)>",
      "",
      "[bad](javascript:alert(1)) [file](file:///etc/passwd) [ok](https://x.dev)",
      "",
      "```html",
      "<script>alert(1)</script>",
      "```",
    ].join("\n"),
  );
  assert.doesNotMatch(html, /<script>/i);
  assert.doesNotMatch(html, /<img/i);
  assert.match(html, /&lt;script&gt;alert\(1\)&lt;\/script&gt;/);
  assert.doesNotMatch(html, /href="javascript:/i);
  assert.doesNotMatch(html, /href="file:/i);
  assert.match(html, /href="https:\/\/x.dev"/);
  assert.match(html, /<pre class="md-pre"><code class="language-html">&lt;script&gt;alert\(1\)&lt;\/script&gt;<\/code><\/pre>/);
});

test("malformed tables and unclosed fences stay readable and do not crash", () => {
  const html = render(
    ["| a | b |", "| c | d |", "", ":::unknown:::", "", "```ts", "const x = 1;", "", "still code?"].join("\n"),
  );
  assert.doesNotMatch(html, /<table>/);
  assert.match(html, /\| a \| b \|/);
  assert.match(html, /\| c \| d \|/);
  assert.match(html, /:::unknown:::/);
  assert.match(html, /<pre class="md-pre"><code class="language-ts">const x = 1;\n\nstill code\?<\/code><\/pre>/);
});

test("a code block's text is exactly the fenced code, ready to copy", () => {
  const code = "const x = 1;\nif (x) {\n  console.log(x);\n}";
  const html = render(`\`\`\`ts\n${code}\n\`\`\``);
  const match = /<pre class="md-pre"><code class="language-ts">([\s\S]*)<\/code><\/pre>/.exec(html);
  assert.equal(match?.[1], code);
});
