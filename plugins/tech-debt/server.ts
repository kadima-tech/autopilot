import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { MERGED_EVENT, POST_MERGE_AGENT, POST_MERGE_CAPABILITY, SCANNER_AGENT, SCANNER_CAPABILITY, SCAN_EVENT } from "./ids";
import { onMerged } from "./post-merge";
import { recordDebtTurn } from "./record";
import { startScan } from "./scan";
import { debtTools } from "./tools";

/**
 * The technical debt plugin's server half. Installing it adds no node to any
 * project: a project opts in by listing `autopilot.tech-debt/post-merge`
 * (linked from Engineering's `pr.merged`) and `autopilot.tech-debt/scanner`.
 *
 * Nothing here emits an event and every handler catches its own failure, so a
 * debt node can be skipped or fail without holding up a ticket or a merge.
 */
export default defineTrustedPlugin({
  setup(host) {
    const deps = { db: host.core.db, storage: host.storage, turns: host.turns };
    host.turns?.handle({ agent: POST_MERGE_AGENT, onResult: (result) => recordDebtTurn(host.storage, result, "code_change") });
    host.turns?.handle({ agent: SCANNER_AGENT, onResult: (result) => recordDebtTurn(host.storage, result, "existing") });
    host.workflow?.handle({
      agent: POST_MERGE_AGENT,
      capability: POST_MERGE_CAPABILITY,
      event: MERGED_EVENT,
      handle: (ctx) => onMerged(deps, { projectId: ctx.projectId, payload: ctx.payload, node: ctx.delivery?.to ?? null, log: ctx.log }),
    });
    host.workflow?.handle({
      agent: SCANNER_AGENT,
      capability: SCANNER_CAPABILITY,
      event: SCAN_EVENT,
      handle: async (ctx) => {
        const scope = typeof ctx.payload.scope === "string" ? ctx.payload.scope : undefined;
        const started = await startScan(deps, { projectId: ctx.projectId, scope, node: ctx.delivery?.to ?? null });
        if (!started.queued) ctx.log(`technical debt scan was not started: ${started.reason}`);
        return started;
      },
    });
    for (const tool of debtTools(deps)) host.tools.register(tool);
    host.agents?.extend({
      role: "pm",
      instructions: [
        "Technical debt. If the autopilot.tech-debt tools are offered to you, the project keeps a record of technical debt found after merges and by codebase scans. Read it with autopilot.tech-debt.list; start a scan with autopilot.tech-debt.scan only when the user asks for one.",
        "Never solve or reprioritise a debt item on your own. To propose solving one (starting a workstream for it) or prioritising it, call autopilot.tech-debt.ask, put the question to the user in your reply and stop. Only after they answer, call autopilot.tech-debt.act. A yes to solving gives you a ticket brief: propose it with planning.action, so the project's autonomy and worker-start rules still apply. A failed or missing debt check is never a reason to hold up a ticket or a merge.",
      ].join("\n"),
    });
  },
});
