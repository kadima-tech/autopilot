/*
 * Discovery vectors: records an agent sends with `autopilot discovery
 * record`, each against the ticket's discovery, with the TypeScript answer
 * (the refusal, or the record, its conversation message, what the agent is
 * told and the approval it opens), so `crates/contracts` is held to the same
 * rules and wording (`src/discovery.ts`).
 */

import { BUG_REPORT_MARKER } from "../src/bug-report";
import {
  DISCOVERY_ACCESS_ACTION,
  DISCOVERY_CHOICE_ACTION,
  checkDiscoveryRecord,
  discoveryMessage,
  discoveryRecordBlock,
  discoveryRecordNext,
  discoveryRequest,
  discoveryWaiting,
  freshDiscovery,
  recordedDiscovery,
  reproductionAfterProblem,
  reproductionHandoff,
  ticketIsBug,
  type DiscoveryRecordContext,
  type ProjectTaskDiscovery,
} from "../src/discovery";

const WORKSTREAM = "ws_1";
const TASK = "ptask_1";
const AT = "2026-01-01T00:00:00.000Z";

const plain: DiscoveryRecordContext = { constraints: [], asked: [], bug: false, canAsk: true };
const asked: DiscoveryRecordContext = { ...plain, asked: ["Autopilot control plane · asked the user"] };
const bug: DiscoveryRecordContext = { ...asked, bug: true };
const constrained: DiscoveryRecordContext = { ...plain, constraints: ["No database operations by hand", "Keep the API stable"] };

const inspected = ["Webhook dispatcher", "Retry tests"];
const packages = [
  { title: "Make delivery idempotent", risk: "Prevents duplicate webhooks." },
  { title: "Route delivery through the queue", risk: "Gives operators a rollback path." },
];
const optionA = {
  title: "No-op migration plus a runbook",
  changes: "Marks P3009 as applied.",
  manualSteps: ["Run `prisma migrate resolve` against dev", "Re-run the deploy"],
  repositories: ["iam-service"],
  size: "small",
  violates: ["No database operations by hand"],
};
const optionB = {
  title: "Resolve mode in the migration runner",
  changes: "Adds a resolve mode the deploy runs first.",
  repositories: ["iam-service", "migration-runner"],
  size: "medium",
  risk: "Touches the shared runner.",
};
const reproduction = { how: "investigate", target: "MyApp on Mac Studio", command: "tail -n 3 app.log", observed: "capture failed: no checkout" };

const RECORDS: Array<{ case: string; raw: unknown; context: DiscoveryRecordContext }> = [
  { case: "proceed", raw: { recommendation: "proceed", summary: "The retry guard covers replays.", inspected, risks: ["Bounded retries"] }, context: plain },
  { case: "proceed, trimmed with defaults", raw: { recommendation: "proceed", summary: "  padded  ", inspected: ["  Code  "], token: "ignored", extra: 1 }, context: plain },
  { case: "proceed, Unicode", raw: { recommendation: "proceed", summary: "Ünïcode — 🚀 数字", inspected: ["Wörk 🚀"] }, context: plain },
  { case: "proceed, nothing inspected", raw: { recommendation: "proceed" }, context: plain },
  { case: "proceed, could not inspect", raw: { recommendation: "proceed", inspected, couldNotInspect: ["Staging queue"] }, context: plain },
  { case: "proceed, extra fields of other recommendations dropped", raw: { recommendation: "proceed", inspected, packages, options: [optionA, optionB], missingAccess: "x", unrequestable: "y" }, context: constrained },
  { case: "split", raw: { recommendation: "split", summary: "Two risks.", inspected, risks: ["Duplicates", "Rollback"], packages }, context: plain },
  { case: "split, one package", raw: { recommendation: "split", inspected, packages: packages.slice(0, 1) }, context: plain },
  { case: "blocked, no access named", raw: { recommendation: "blocked", couldNotInspect: ["Staging queue"] }, context: asked },
  { case: "blocked, never asked", raw: { recommendation: "blocked", couldNotInspect: ["Staging queue"], missingAccess: "Read access to the staging queue" }, context: plain },
  { case: "blocked, never asked but cannot ask", raw: { recommendation: "blocked", missingAccess: "Read access" }, context: { ...plain, canAsk: false } },
  { case: "blocked, unrequestable", raw: { recommendation: "blocked", missingAccess: "The vendor's status page", unrequestable: "  Behind the vendor's login  " }, context: plain },
  {
    case: "blocked after asking",
    raw: { recommendation: "blocked", summary: "Cannot see staging.", inspected: ["Dispatcher"], couldNotInspect: ["Queue config", "Dead letters"], missingAccess: "Read access to staging", packages, options: [optionA, optionB] },
    context: asked,
  },
  { case: "blocked, bug not reproduced", raw: { recommendation: "blocked", missingAccess: "A target for MyApp" }, context: bug },
  { case: "options", raw: { recommendation: "options", summary: "P3009 blocks deploys.", inspected, options: [optionA, optionB] }, context: constrained },
  { case: "options, no summary", raw: { recommendation: "options", inspected, options: [{ ...optionA, violates: [] }, optionB] }, context: plain },
  { case: "options, one approach", raw: { recommendation: "options", inspected, options: [optionB] }, context: constrained },
  { case: "options, unstated constraint", raw: { recommendation: "options", inspected, options: [{ ...optionA, violates: ["No downtime"] }, optionB] }, context: constrained },
  { case: "options, no constraints stated", raw: { recommendation: "options", inspected, options: [optionA, optionB] }, context: plain },
  {
    case: "options, constraint quoted loosely",
    raw: { recommendation: "options", inspected, options: [{ ...optionA, violates: ['"no database operations by hand"', " KEEP THE API STABLE "] }, optionB] },
    context: constrained,
  },
  { case: "options, could not inspect", raw: { recommendation: "options", inspected, couldNotInspect: ["Dev database"], options: [optionA, optionB] }, context: constrained },
  { case: "bug, no reproduction", raw: { recommendation: "proceed", inspected }, context: bug },
  { case: "bug, split without reproduction", raw: { recommendation: "split", inspected, packages }, context: bug },
  { case: "bug, reproduced", raw: { recommendation: "proceed", inspected, reproduction }, context: bug },
  { case: "bug, reproduced by a test, blank target", raw: { recommendation: "proceed", inspected, reproduction: { how: "test", target: "   ", command: "pnpm test", observed: "1 failing" } }, context: bug },
  { case: "reproduction on a ticket that is no bug", raw: { recommendation: "proceed", inspected, reproduction: { how: "tool", command: "autopilot tool x", observed: "error" } }, context: plain },
  { case: "invalid: no recommendation", raw: {}, context: plain },
  { case: "invalid: unknown recommendation", raw: { recommendation: "merge" }, context: plain },
  { case: "invalid: array", raw: [1], context: plain },
  { case: "invalid: text", raw: "proceed", context: plain },
  { case: "invalid: null", raw: null, context: plain },
  { case: "invalid: long summary", raw: { recommendation: "proceed", summary: "x".repeat(4001), inspected }, context: plain },
  { case: "invalid: blank inspected item", raw: { recommendation: "proceed", inspected: ["  "] }, context: plain },
  { case: "invalid: too many risks", raw: { recommendation: "proceed", inspected, risks: Array.from({ length: 21 }, (_, i) => `Risk ${i}`) }, context: plain },
  { case: "invalid: too many packages", raw: { recommendation: "split", inspected, packages: Array.from({ length: 9 }, () => packages[0]) }, context: plain },
  { case: "invalid: package without risk", raw: { recommendation: "split", inspected, packages: [{ title: "A" }, packages[1]] }, context: plain },
  { case: "invalid: option size", raw: { recommendation: "options", inspected, options: [{ ...optionB, size: "huge" }, optionB] }, context: plain },
  { case: "invalid: option title too long", raw: { recommendation: "options", inspected, options: [{ ...optionB, title: "t".repeat(201) }, optionB] }, context: plain },
  { case: "invalid: too many repositories", raw: { recommendation: "options", inspected, options: [{ ...optionB, repositories: Array.from({ length: 11 }, (_, i) => `repo-${i}`) }, optionB] }, context: plain },
  { case: "invalid: too many options", raw: { recommendation: "options", inspected, options: Array.from({ length: 7 }, () => optionB) }, context: plain },
  { case: "invalid: reproduction without output", raw: { recommendation: "proceed", inspected, reproduction: { how: "test", command: "x" } }, context: bug },
  { case: "invalid: reproduction how", raw: { recommendation: "proceed", inspected, reproduction: { ...reproduction, how: "guess" } }, context: bug },
  { case: "invalid: missing access not text", raw: { recommendation: "blocked", missingAccess: 5 }, context: asked },
];

function recordAnswer(raw: unknown, context: DiscoveryRecordContext) {
  const checked = checkDiscoveryRecord(raw, context);
  if (!checked.ok) return { error: checked.error };
  const discovery = recordedDiscovery(checked.input, context, WORKSTREAM, AT);
  return {
    discovery,
    message: discoveryMessage(discovery),
    next: discoveryRecordNext(discovery.status),
    request: discoveryRequest(TASK, discovery),
  };
}

const current = (status: ProjectTaskDiscovery["status"]) => freshDiscovery(status, WORKSTREAM, false, AT);

/** Discoveries with what a record never holds yet: a decision, a choice, a proved reproduction. */
const MESSAGES: ProjectTaskDiscovery[] = [
  {
    ...current("option_chosen"),
    summary: "Two approaches.",
    constraints: ["No downtime"],
    options: [
      { title: "A", changes: "a", manualSteps: [], repositories: [], size: "small", risk: "", violates: [] },
      { title: "B", changes: "b", manualSteps: ["merge"], repositories: ["web"], size: "large", risk: "slow", violates: ["No downtime"] },
    ],
    choice: { option: 2, title: "B", text: "carefully", decidedBy: "Sam", decidedAt: AT },
  },
  { ...current("option_chosen"), choice: { option: null, title: "Your own approach", text: "Mine", decidedBy: "Sam", decidedAt: AT } },
  {
    ...current("risk_accepted"),
    risks: ["r"],
    packages: [{ title: "P", risk: "p", repoId: "repo_1", repoName: "api" }],
    reproduction: { how: "tool", target: null, command: "x", before: "bad", after: "good", provedAt: AT },
  },
  { ...current("blocked"), missingAccess: null, unrequestable: "Nobody can grant it", asked: ["one", "two"] },
  { ...current("blocked"), bug: true, missingAccess: "Logs" },
  { ...current("needs_human"), summary: "Which repository?" },
  { ...current("split_proposed"), packages: [] },
];

export function renderDiscoveryVectors(): string {
  const records = RECORDS.map(({ case: name, raw, context }) => ({ case: name, raw, context, answer: recordAnswer(raw, context) }));
  const blocks = [
    { applies: false, current: null },
    { applies: false, current: current("discovering") },
    { applies: true, current: null },
    { applies: true, current: current("discovering") },
    { applies: true, current: current("proceed") },
    { applies: true, current: current("options_proposed") },
  ].map((entry) => ({ ...entry, current: entry.current && { status: entry.current.status, label: entry.current.label }, block: discoveryRecordBlock(entry.applies, entry.current) }));
  const waiting = ([DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION] as const).map((action) => ({ action, approvalId: "apv_0123456789", waiting: discoveryWaiting(action, "apv_0123456789") }));
  const messages = MESSAGES.map((discovery) => ({ discovery, message: discoveryMessage(discovery) }));
  const bugs = [
    { labels: ["bug"] },
    { labels: ["Bug"] },
    { labels: ["type: bug"] },
    { labels: ["kind/bug"] },
    { labels: [{ name: "regression" }] },
    { labels: ["defect", "ui"] },
    { labels: [] },
    { labels: ["enhancement"] },
    { labels: ["debugger"] },
    { labels: [{ name: "bugfix-later" }] },
    { labels: [{ name: 5 }, 7, null] },
    { labels: "bug" },
    { labels: null },
    { objective: `${BUG_REPORT_MARKER}\n\nCapture fails` },
    { objective: "Add a capture button", labels: ["Ünïcode-BUG"] },
    { objective: 5 },
  ].map((ticket) => ({ ticket, bug: ticketIsBug(ticket) }));
  const recorded = [
    { how: "tool", target: null, command: "autopilot tool capture '{}'", before: "error: no checkout", after: null, provedAt: null },
    { how: "investigate", target: "MyApp", command: "cat out.md", before: "```\nboom\n```", after: null, provedAt: null },
    { how: "test", target: "", command: "pnpm test", before: "1 failing `x`", after: null, provedAt: null },
  ] as const;
  const afters = [null, "", "  ", " error: no checkout\n", "captured 1 frame", "fine ```` ok", "  Ünïcode 🚀  "];
  const handoffs = recorded.flatMap((reproduction) =>
    afters.map((after) => {
      const problem = reproductionAfterProblem(reproduction, after);
      return { reproduction, after, problem, section: problem ? null : reproductionHandoff(reproduction, String(after).trim()) };
    }),
  );
  return `${JSON.stringify({ records, blocks, waiting, messages, bugs, handoffs }, null, 2)}\n`;
}
