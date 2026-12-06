import { ACTIVE_WORKSTREAM_STATUSES } from "@autopilot/contracts";

/** `ACTIVE_WORKSTREAM_STATUSES` as a SQL list, for `status in (...)`. */
export const ACTIVE_WORKSTREAM_SQL = ACTIVE_WORKSTREAM_STATUSES.map((status) => `'${status}'`).join(",");
