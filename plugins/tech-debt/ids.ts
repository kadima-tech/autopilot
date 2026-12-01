/** The containers a project opts into. Installing the plugin does not add them. */
export const PLUGIN_ID = "autopilot.tech-debt";
export const POST_MERGE_AGENT = `${PLUGIN_ID}/post-merge`;
export const SCANNER_AGENT = `${PLUGIN_ID}/scanner`;
export const POST_MERGE_CAPABILITY = "debt.post_merge";
export const SCANNER_CAPABILITY = "debt.scan";
/** The platform's event for a merged change request. */
export const MERGED_EVENT = "pr.merged";
/** The event that starts a codebase scan; a workflow link or the Project Lead sends it. */
export const SCAN_EVENT = "debt.scan_requested";
