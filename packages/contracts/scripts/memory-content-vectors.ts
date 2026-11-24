/*
 * Memory content vectors: statements, titles, evidence and tags with the
 * TypeScript filter's answer (the cleaned memory, or the refusal), so
 * `crates/contracts` is held to the same write-path boundary
 * (`src/memory-content.ts`). Every refusal rule has a case on each side of it.
 */

import { MemoryContentError, sanitizeMemoryStatement, normalizeTags } from "../src/memory-content";

interface Case {
  name: string;
  statement: unknown;
  title?: unknown;
  evidence?: unknown;
  tags?: unknown;
}

// Ends on a letter, so trimming does not shorten it below the boundary being tested.
const long = (n: number) => `${"Retries stay bounded. ".repeat(Math.ceil(n / 22)).slice(0, n - 1)}x`;

const CASES: Case[] = [
  { name: "a plain claim is kept and trimmed", statement: "  Retries are bounded at three attempts.  ", title: "  Retries ", evidence: " the run log " },
  { name: "windows line endings become newlines", statement: "Retries are bounded.\r\nBackoff doubles each time." },
  { name: "a short statement is refused", statement: "Too short" },
  { name: "twelve characters is enough", statement: "Twelve chars" },
  { name: "a missing statement is refused", statement: null },
  { name: "a statement at the length limit is kept", statement: long(1200) },
  { name: "a statement over the length limit is refused", statement: long(1201) },
  { name: "a long title is cut", statement: "Retries are bounded at three.", title: "T".repeat(200) },
  { name: "long evidence is cut", statement: "Retries are bounded at three.", evidence: "E".repeat(900) },
  { name: "a control character is refused", statement: "Retries are \u0007bounded at three." },
  { name: "a control character in evidence is refused", statement: "Retries are bounded at three.", evidence: "bad\u0001" },
  { name: "tabs are allowed", statement: "Retries are\tbounded at three." },
  { name: "six lines are a claim", statement: "One line here.\nTwo\nThree\nFour\nFive\nSix" },
  { name: "seven lines are a pasted block", statement: "One line here.\nTwo\nThree\nFour\nFive\nSix\nSeven" },
  { name: "four long lines are a pasted block", statement: `${long(300)}\n${long(300)}\n${long(300)}\n${long(100)}` },
  { name: "a speaker line is a transcript", statement: "User: please remember that retries are important.\nAssistant: I will retry." },
  { name: "a speaker with a name is a transcript", statement: "PM (Ana) > we agreed to retry three times" },
  { name: "role JSON is a transcript", statement: 'Saved {"role": "assistant", "content": "retry"} for later.' },
  { name: "numbered turns are a transcript", statement: "Turn 3: the retry count was raised to three." },
  { name: "a timestamped line is a transcript", statement: "[10:42] retries were raised to three attempts" },
  { name: "a transcript heading is a transcript", statement: "Conversation history:\nwe talked about retries" },
  { name: "the word user mid-sentence is fine", statement: "Every user sees the retry banner after three failures." },
  { name: "an acceptance criteria heading is ticket text", statement: "## Acceptance criteria\n- Retry transient failures\n- Bounded attempts" },
  { name: "a user story is ticket text", statement: "As a user I want retries to be bounded at three." },
  { name: "steps to reproduce are ticket text", statement: "Steps to reproduce the retry loop are in the issue." },
  { name: "a ticket id is ticket text", statement: "Retries were bounded in ENG-1234 last week." },
  { name: "an internal id is ticket text", statement: "Retries were bounded in ptask_abc123def." },
  { name: "a diff is repository content", statement: "diff --git a/src/retry.ts b/src/retry.ts\n+try { retry() }" },
  { name: "an import is code", statement: "import { retry } from 'lib/retry'\nis how the client retries." },
  { name: "a function is code", statement: "async function retry() { return 3 } is the helper." },
  { name: "a Rust function is code", statement: "pub fn retry(count: u32) bounds the attempts." },
  { name: "a file path is repository content", statement: "The retry limit lives in src/retry/config.ts these days." },
  { name: "a command is a command log", statement: "$ pnpm test --filter retry\npasses after the change" },
  { name: "the word git in prose is fine", statement: "Our git history shows retries were always bounded." },
  { name: "a private key is a secret", statement: "-----BEGIN RSA PRIVATE KEY----- was committed once, never again." },
  { name: "a live key is a secret", statement: "The deploy key is api_key = sk_live_ABCDEFGHIJKLMNOPQRSTUV and must be reused." },
  { name: "a GitHub token is a secret", statement: "Use ghp_ABCDEFGHIJKLMNOPQRSTUVWX for the release job." },
  { name: "a Slack token is a secret", statement: "The bot token xoxb-1234567890-abcdef stays in the vault." },
  { name: "an AWS key is a secret", statement: "AKIAABCDEFGHIJKLMNOP is the old access key id." },
  { name: "a JWT is a secret", statement: "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N is a session." },
  { name: "a password assignment is a secret", statement: "The staging password: hunter2hunter2 is shared." },
  { name: "a connection string is a secret", statement: "Connect with postgres://admin:s3cret@db.internal/app when debugging." },
  { name: "a bearer token is a secret", statement: "Send Bearer abcdefghijklmnopqrstuvwxyz0123456789 to the API." },
  { name: "a secret in evidence is refused", statement: "Retries are bounded at three.", evidence: "api_key=abcdefghijkl" },
  { name: "a long mixed token is a secret", statement: "Rotate Zk3qP9xW2mLr7Tn4Vb8Yc1Hd6Fs5Ja0Ge the old value now." },
  { name: "a long word without digits is fine", statement: "Pneumonoultramicroscopicsilicovolcanoconiosis appears in the retry docs." },
  { name: "tags are cleaned, deduplicated and capped", statement: "Retries are bounded at three.", tags: ["notes-api", " Release Day ", "#ops!", "notes-api", "a", "b", "c", "d", "e", "f", "g"] },
  { name: "a long tag is cut", statement: "Retries are bounded at three.", tags: ["x".repeat(60)] },
  { name: "tags that clean to nothing are dropped", statement: "Retries are bounded at three.", tags: ["!!!", "", null, 7] },
  { name: "tags that are not a list are none", statement: "Retries are bounded at three.", tags: "ops" },
  { name: "a non-string statement is read as text", statement: 123456789012345 },
];

export function renderMemoryContentVectors(): string {
  const vectors = CASES.map((entry) => {
    const options = { title: entry.title, evidence: entry.evidence, tags: entry.tags };
    try {
      return { ...entry, result: sanitizeMemoryStatement(entry.statement, options) };
    } catch (error) {
      if (!(error instanceof MemoryContentError)) throw error;
      return { ...entry, refusal: error.message };
    }
  });
  const tags = [["notes-api", " Release Day ", "#ops!"], [" A  B ", "x".repeat(41)], []].map((input) => ({
    input,
    result: normalizeTags({ tags: input }),
  }));
  return `${JSON.stringify({ sanitize: vectors, tags }, null, 2)}\n`;
}
