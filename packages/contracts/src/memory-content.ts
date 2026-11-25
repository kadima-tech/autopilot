/**
 * The write-path boundary. The Rust port (`crates/contracts/src/memory_content.rs`)
 * is held to this one by `fixtures/memory-content.json`
 * (`scripts/memory-content-vectors.ts`), so a change here regenerates it.
 *
 * Memory is a small set of durable claims. Transcripts, ticket text,
 * repository contents, code and secrets are refused here, before any row is
 * written. This is intentionally a deterministic filter rather than a prompt
 * instruction: a worker candidate or a PM assessment cannot argue its way past
 * it, and the tests exercise each rejected shape.
 */

export const MAX_MEMORY_STATEMENT = 1200;
export const MAX_MEMORY_TITLE = 160;
export const MAX_MEMORY_EVIDENCE = 800;
export const MAX_MEMORY_TAGS = 8;

export interface SanitizedMemory {
  title: string;
  statement: string;
  tags: string[];
  evidence: string;
}

export class MemoryContentError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "MemoryContentError";
  }
}

/** Wording kept in one place so the tool result explains the refusal. */
const REFUSALS = {
  empty: "A memory needs a concise statement of at least 12 characters.",
  tooLong: `A memory statement can be at most ${MAX_MEMORY_STATEMENT} characters.`,
  multiLine: "A memory must be one claim, not a document or a pasted block.",
  transcript:
    "Memory cannot contain a conversation transcript. Write the durable claim the session established, not the conversation itself.",
  ticket:
    "Memory cannot contain ticket text, acceptance criteria or an issue description. Write the reusable lesson the ticket established.",
  repository:
    "Memory cannot contain repository contents, a diff, code, file listings or a command log. Write the reusable lesson, not the code.",
  secret:
    "Memory cannot contain a secret, credential, token, private key or connection string.",
  binary: "Memory must be plain text; control characters are not allowed.",
};

const TRANSCRIPT_LINE = /^\s*(?:user|human|assistant|agent|pm|system|ai)\s*(?:\([^)]*\))?\s*[:>]/im;
const TRANSCRIPT_JSON = /"(?:role|speaker)"\s*:\s*"(?:user|human|assistant|system|agent|pm)"/i;
const TRANSCRIPT_TURN = /^\s*(?:turn|message)\s+\d+\s*[:.]/im;
const TRANSCRIPT_TIMESTAMP = /^\s*\[?\d{1,2}:\d{2}(?::\d{2})?\]?\s+\S/im;
const TRANSCRIPT_SUMMARY = /^\s*(?:transcript|conversation history|chat history)\s*:?\s*$/im;

const TICKET_HEADING =
  /^\s*#{1,6}\s*(?:acceptance criteria|objective|description|requirements|user story|ticket|issue)\b/im;
const TICKET_PHRASE =
  /\b(?:acceptance criteria|definition of done|as a (?:user|developer|pm)|ticket description|issue body|reproduction steps|steps to reproduce)\b/i;
const TICKET_ID = /\b(?:ptask|paction|dreview|dver|ws)_[a-z0-9]{6,}\b|\b[A-Z]{2,10}-\d{1,6}\b/;

const REPO_DIFF = /^(?:diff --git|@@\s|index [0-9a-f]{7,}|\+\+\+ |--- )/m;
const REPO_CODE =
  /^\s*(?:import\s+.+\s+from\s+['"]|export\s+(?:default\s+)?(?:async\s+)?(?:function|class|const|interface|type)\b|(?:async\s+)?function\s+\w+\s*\(|(?:pub\s+)?fn\s+\w+\s*\(|class\s+\w+\s*[:{])/m;
const REPO_PATH = /\b(?:src|apps|packages|workers|node_modules)\/[A-Za-z0-9_./-]+\.[A-Za-z0-9]+\b/;
const REPO_COMMAND = /^\s*(?:\$\s+)?(?:pnpm|npm|yarn|cargo|git|docker|kubectl|curl)\s+\S+/m;

const SECRET_PATTERNS: RegExp[] = [
  /-----BEGIN [A-Z ]*PRIVATE KEY-----/i,
  /\b(?:sk|rk|pk)_(?:live|test|proj)?_?[A-Za-z0-9]{16,}\b/,
  /\bgh[pousr]_[A-Za-z0-9]{20,}\b/,
  /\bxox[baprs]-[A-Za-z0-9-]{10,}\b/,
  /\bAKIA[0-9A-Z]{16}\b/,
  /\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b/,
  /\b(?:api[_-]?key|secret|password|passwd|access[_-]?token|auth[_-]?token)\s*[:=]\s*\S{6,}/i,
  /\b(?:postgres(?:ql)?|mysql|mongodb(?:\+srv)?|redis):\/\/[^\s]+:[^\s]+@/i,
  /\bBearer\s+[A-Za-z0-9._~+/-]{20,}=*/,
];

function looksHighEntropy(token: string): boolean {
  if (token.length < 32 || token.length > 200) return false;
  if (!/[A-Za-z]/.test(token) || !/\d/.test(token)) return false;
  if (/^[a-z-]+$/i.test(token)) return false;
  // A long mixed token with no word breaks is much more likely a credential
  // than prose; prose keeps spaces and punctuation.
  return /^[A-Za-z0-9_+/=-]+$/.test(token);
}

export function sanitizeMemoryStatement(raw: unknown, options: { title?: unknown; evidence?: unknown; tags?: unknown } = {}): SanitizedMemory {
  const statement = String(raw ?? "").replace(/\r\n/g, "\n").trim();
  const title = String(options.title ?? "").trim().slice(0, MAX_MEMORY_TITLE);
  const evidence = String(options.evidence ?? "").trim().slice(0, MAX_MEMORY_EVIDENCE);

  if (statement.length < 12) throw new MemoryContentError(REFUSALS.empty);
  if (statement.length > MAX_MEMORY_STATEMENT) throw new MemoryContentError(REFUSALS.tooLong);
  if (/[\u0000-\u0008\u000b\u000c\u000e-\u001f]/.test(statement) || /[\u0000-\u0008\u000b\u000c\u000e-\u001f]/.test(evidence)) {
    throw new MemoryContentError(REFUSALS.binary);
  }
  // A claim may be two or three lines, but a pasted block is not a claim.
  if (statement.split("\n").length > 6 || statement.length > 900 && statement.split("\n").length > 3) {
    throw new MemoryContentError(REFUSALS.multiLine);
  }
  if (TRANSCRIPT_LINE.test(statement) || TRANSCRIPT_JSON.test(statement) || TRANSCRIPT_TURN.test(statement) || TRANSCRIPT_TIMESTAMP.test(statement) || TRANSCRIPT_SUMMARY.test(statement)) {
    throw new MemoryContentError(REFUSALS.transcript);
  }
  if (TICKET_HEADING.test(statement) || TICKET_PHRASE.test(statement) || TICKET_ID.test(statement)) {
    throw new MemoryContentError(REFUSALS.ticket);
  }
  if (REPO_DIFF.test(statement) || REPO_CODE.test(statement) || REPO_PATH.test(statement) || REPO_COMMAND.test(statement)) {
    throw new MemoryContentError(REFUSALS.repository);
  }
  for (const pattern of SECRET_PATTERNS) {
    if (pattern.test(statement) || pattern.test(evidence)) throw new MemoryContentError(REFUSALS.secret);
  }
  for (const token of statement.split(/\s+/)) {
    if (looksHighEntropy(token)) throw new MemoryContentError(REFUSALS.secret);
  }
  return { title, statement, tags: normalizeTags(options), evidence };
}

export function normalizeTags(input: { tags?: unknown }): string[] {
  const raw = Array.isArray(input.tags) ? input.tags : [];
  const tags: string[] = [];
  for (const value of raw) {
    const tag = String(value ?? "")
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9 _-]/g, "")
      .trim()
      .replace(/\s+/g, "-")
      .slice(0, 40);
    if (tag && !tags.includes(tag)) tags.push(tag);
    if (tags.length >= MAX_MEMORY_TAGS) break;
  }
  return tags;
}

/** The search vector expression, kept identical on insert, correction and rebuild. */
export const MEMORY_SEARCH_VECTOR_SQL = `to_tsvector('english', coalesce(title,'') || ' ' || statement || ' ' || tags::text)`;
