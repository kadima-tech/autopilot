import { Fragment, type ReactNode } from "react";
import { matchAttachmentMention, type AttachmentMention } from "@autopilot/contracts";

/**
 * A deliberately small Markdown renderer for activity output.
 *
 * Agent answers are Markdown, but they are untrusted text from a harness, so
 * this builds React nodes instead of HTML: no `dangerouslySetInnerHTML`, and
 * links are limited to schemes that cannot execute script. It covers the block
 * and inline constructs harnesses actually emit (headings, lists, quotes,
 * fenced code, tables, emphasis, links and inline code) rather than trying to
 * be a complete CommonMark implementation.
 */
export function Markdown({
  text,
  className,
  renderMention,
}: {
  text: string;
  className?: string;
  /** Render an `@⟦name⟧(attachment:id)` prompt mention inline, when supported. */
  renderMention?: (mention: AttachmentMention) => ReactNode;
}) {
  const source = normalize(text);
  if (!source.trim()) return null;
  const classes = className ? `markdown ${className}` : "markdown";
  return <div className={classes}>{renderBlocks(source.split("\n"), renderMention)}</div>;
}

/**
 * The one line a collapsed thinking block shows: the latest non-empty line,
 * with Markdown decoration removed so it reads as a status line rather than
 * source.
 */
export function latestThinkingLine(text: string): string {
  const lines = normalize(text)
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  const latest = lines[lines.length - 1] ?? "";
  return latest
    .replace(/^#{1,6}\s+/, "")
    .replace(/^>\s*/, "")
    .replace(/^([-*+]|\d+[.)])\s+/, "")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/[*_~`]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

const HEADING_TAG = {
  1: "h1",
  2: "h2",
  3: "h3",
  4: "h4",
  5: "h5",
  6: "h6",
} as const;

const SAFE_LINK = /^(https?:\/\/|mailto:|\/|#)/i;

function normalize(text: string): string {
  return String(text ?? "")
    .replace(/\r\n?/g, "\n")
    // Harnesses are told NO_COLOR, but a non-conforming one must not leak
    // escape sequences into the activity pane.
    .replace(/\u001b\[[0-?]*[ -/]*[@-~]/g, "");
}

function isBlank(line: string): boolean {
  return line.trim().length === 0;
}

function isBlockStart(line: string): boolean {
  return (
    /^ {0,3}(`{3,}|~{3,})/.test(line) ||
    /^ {0,3}#{1,6}\s+/.test(line) ||
    /^ {0,3}>/.test(line) ||
    /^ {0,3}([-*_])\s*(?:\1\s*){2,}$/.test(line) ||
    /^(\s*)([-*+]|\d+[.)])\s+/.test(line)
  );
}

function renderBlocks(
  lines: string[],
  renderMention?: (mention: AttachmentMention) => ReactNode,
): ReactNode[] {
  const out: ReactNode[] = [];
  let i = 0;
  let key = 0;

  const push = (node: ReactNode) => {
    out.push(<Fragment key={`block-${key++}`}>{node}</Fragment>);
  };

  while (i < lines.length) {
    const line = lines[i] ?? "";
    if (isBlank(line)) {
      i += 1;
      continue;
    }

    // Fenced code. An unclosed fence runs to the end, which is what a streamed
    // answer looks like while it is still being written.
    const fence = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)\s*$/.exec(line);
    if (fence) {
      const marker = fence[1] ?? "```";
      const language = (fence[2] ?? "").trim();
      const code: string[] = [];
      i += 1;
      while (i < lines.length) {
        const current = lines[i] ?? "";
        if (current.trimStart().startsWith(marker)) {
          i += 1;
          break;
        }
        code.push(current);
        i += 1;
      }
      push(
        <pre className="md-pre">
          <code className={language ? `language-${language}` : undefined}>{code.join("\n")}</code>
        </pre>,
      );
      continue;
    }

    const heading = /^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$/.exec(line);
    if (heading) {
      const level = heading[1]!.length as 1 | 2 | 3 | 4 | 5 | 6;
      const Tag = HEADING_TAG[level];
      push(<Tag>{renderInline(heading[2] ?? "", `heading-${key}`, 0, renderMention)}</Tag>);
      i += 1;
      continue;
    }

    if (/^ {0,3}([-*_])\s*(?:\1\s*){2,}$/.test(line)) {
      push(<hr />);
      i += 1;
      continue;
    }

    if (/^ {0,3}>/.test(line)) {
      const quote: string[] = [];
      while (i < lines.length && !isBlank(lines[i] ?? "") && /^ {0,3}>/.test(lines[i] ?? "")) {
        quote.push((lines[i] ?? "").replace(/^ {0,3}>\s?/, ""));
        i += 1;
      }
      push(<blockquote>{renderBlocks(quote, renderMention)}</blockquote>);
      continue;
    }

    const list = parseListItem(line);
    if (list) {
      const rendered = renderList(lines, i, list.indent, `list-${key}`, renderMention);
      if (rendered) {
        push(rendered.node);
        i = rendered.next;
        continue;
      }
    }

    if (line.includes("|") && i + 1 < lines.length && isTableDelimiter(lines[i + 1] ?? "")) {
      const header = splitTableRow(line);
      const aligns = parseTableAligns(lines[i + 1] ?? "");
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && (lines[i] ?? "").includes("|") && !isBlank(lines[i] ?? "")) {
        rows.push(splitTableRow(lines[i] ?? ""));
        i += 1;
      }
      push(
        <table>
          <thead>
            <tr>
              {header.map((cell, index) => (
                <th key={`th-${index}`} style={{ textAlign: aligns[index] ?? "left" }}>
                  {renderInline(cell, `th-${key}-${index}`, 0, renderMention)}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((row, rowIndex) => (
              <tr key={`tr-${rowIndex}`}>
                {header.map((_, cellIndex) => (
                  <td key={`td-${cellIndex}`} style={{ textAlign: aligns[cellIndex] ?? "left" }}>
                    {renderInline(row[cellIndex] ?? "", `td-${key}-${rowIndex}-${cellIndex}`, 0, renderMention)}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>,
      );
      continue;
    }

    const paragraph: string[] = [line];
    i += 1;
    while (i < lines.length && !isBlank(lines[i] ?? "") && !isBlockStart(lines[i] ?? "")) {
      paragraph.push(lines[i] ?? "");
      i += 1;
    }
    push(<p>{renderInline(paragraph.join("\n"), `p-${key}`, 0, renderMention)}</p>);
  }

  return out;
}

interface ParsedListItem {
  indent: number;
  ordered: boolean;
  start: number;
  text: string;
}

function parseListItem(line: string): ParsedListItem | null {
  const match = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/.exec(line);
  if (!match) return null;
  const marker = match[2] ?? "";
  const number = Number.parseInt(marker, 10);
  return {
    indent: (match[1] ?? "").length,
    ordered: /^\d/.test(marker),
    start: Number.isFinite(number) ? number : 1,
    text: match[3] ?? "",
  };
}

/**
 * One list level, with deeper items kept as real nested `<ol>`/`<ul>` children
 * of the item they belong to. Mixing marker styles at one indent starts a new
 * list, the way CommonMark closes and reopens the list.
 */
function renderList(
  lines: string[],
  startIndex: number,
  indent: number,
  prefix: string,
  renderMention?: (mention: AttachmentMention) => ReactNode,
): { node: ReactNode; next: number } | null {
  const first = parseListItem(lines[startIndex] ?? "");
  if (!first || first.indent !== indent) return null;
  const ordered = first.ordered;
  const items: ReactNode[] = [];
  let index = 0;
  let i = startIndex;

  while (i < lines.length) {
    const item = parseListItem(lines[i] ?? "");
    if (!item || item.indent !== indent || item.ordered !== ordered) break;
    let text = item.text;
    i += 1;
    const nested: ReactNode[] = [];
    while (i < lines.length) {
      const current = lines[i] ?? "";
      if (isBlank(current)) break;
      const child = parseListItem(current);
      if (child && child.indent > indent) {
        const rendered = renderList(lines, i, child.indent, `${prefix}-nested-${index}`, renderMention);
        if (rendered) {
          nested.push(<Fragment key={`nested-${index}`}>{rendered.node}</Fragment>);
          i = rendered.next;
          continue;
        }
      }
      if (child) break;
      // A wrapped continuation line belongs to this item.
      if (/^\s{2,}\S/.test(current)) {
        text += `\n${current.trim()}`;
        i += 1;
        continue;
      }
      break;
    }
    items.push(
      <li key={`li-${index}`} style={{ marginLeft: 0 }}>
        {renderInline(text, `${prefix}-li-${index}`, 0, renderMention)}
        {nested}
      </li>,
    );
    index += 1;
  }

  if (items.length === 0) return null;
  const node = ordered ? (
    <ol className="md-list" start={first.start !== 1 ? first.start : undefined}>
      {items}
    </ol>
  ) : (
    <ul className="md-list">{items}</ul>
  );
  return { node, next: i };
}

function isTableDelimiter(line: string): boolean {
  if (!line.includes("|")) return false;
  return /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(line);
}

function splitTableRow(line: string): string[] {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((cell) => cell.trim());
}

function parseTableAligns(line: string): Array<"left" | "center" | "right"> {
  return splitTableRow(line).map((cell) => {
    const left = cell.startsWith(":");
    const right = cell.endsWith(":");
    if (left && right) return "center";
    if (right) return "right";
    return "left";
  });
}

function renderInline(
  text: string,
  prefix: string,
  depth: number,
  renderMention?: (mention: AttachmentMention) => ReactNode,
): ReactNode[] {
  if (depth > 8) return [text];

  const nodes: ReactNode[] = [];
  let plain = "";
  let i = 0;

  const flush = () => {
    if (plain) {
      nodes.push(plain);
      plain = "";
    }
  };
  const push = (node: ReactNode) => {
    flush();
    nodes.push(<Fragment key={`${prefix}-${nodes.length}`}>{node}</Fragment>);
  };

  while (i < text.length) {
    const ch = text[i] ?? "";

    if (ch === "\\" && i + 1 < text.length && /[\\`*_{}[\]()#+\-.!~|>]/.test(text[i + 1] ?? "")) {
      plain += text[i + 1];
      i += 2;
      continue;
    }

    if (ch === "@" && renderMention) {
      const mention = matchAttachmentMention(text, i);
      if (mention) {
        const rendered = renderMention(mention);
        if (rendered != null) {
          push(rendered);
          i = mention.end;
          continue;
        }
      }
    }

    if (ch === "`") {
      const end = text.indexOf("`", i + 1);
      if (end > i + 1) {
        push(<code className="inline-code">{text.slice(i + 1, end)}</code>);
        i = end + 1;
        continue;
      }
    }

    if (ch === "[") {
      const close = text.indexOf("]", i + 1);
      if (close > i + 1 && text[close + 1] === "(") {
        const urlEnd = text.indexOf(")", close + 2);
        if (urlEnd > close + 2) {
          const label = text.slice(i + 1, close);
          const href = text.slice(close + 2, urlEnd).trim();
          if (SAFE_LINK.test(href)) {
            push(
              <a
                href={href}
                target={href.startsWith("#") ? undefined : "_blank"}
                rel="noreferrer"
              >
                {renderInline(label, `${prefix}-a${nodes.length}`, depth + 1, renderMention)}
              </a>,
            );
          } else {
            // An unsupported scheme stays visible as source rather than being
            // silently turned into a link or losing its target.
            plain += text.slice(i, urlEnd + 1);
          }
          i = urlEnd + 1;
          continue;
        }
      }
    }

    if (text.startsWith("**", i) || text.startsWith("__", i)) {
      const marker = text.startsWith("**", i) ? "**" : "__";
      const found = matchDelimited(text, i, marker);
      if (found) {
        push(
          <strong>{renderInline(found.content, `${prefix}-strong${nodes.length}`, depth + 1, renderMention)}</strong>,
        );
        i = found.end;
        continue;
      }
    }

    if (text.startsWith("~~", i)) {
      const found = matchDelimited(text, i, "~~");
      if (found) {
        push(<del>{renderInline(found.content, `${prefix}-del${nodes.length}`, depth + 1, renderMention)}</del>);
        i = found.end;
        continue;
      }
    }

    if (ch === "*" || ch === "_") {
      // Do not turn snake_case identifiers into emphasis.
      if (ch === "_" && i > 0 && /[\w]/.test(text[i - 1] ?? "")) {
        plain += ch;
        i += 1;
        continue;
      }
      const found = matchDelimited(text, i, ch);
      if (found) {
        push(<em>{renderInline(found.content, `${prefix}-em${nodes.length}`, depth + 1, renderMention)}</em>);
        i = found.end;
        continue;
      }
    }

    plain += ch;
    i += 1;
  }

  flush();
  return nodes;
}

function matchDelimited(
  text: string,
  start: number,
  marker: string,
): { content: string; end: number } | null {
  const contentStart = start + marker.length;
  if (!text[contentStart] || text[contentStart] === " ") return null;

  const end = text.indexOf(marker, contentStart);
  if (end === -1 || end === contentStart) return null;
  const content = text.slice(contentStart, end);
  if (!content.trim() || content.endsWith(" ")) return null;
  return { content, end: end + marker.length };
}
