/**
 * The messages `/api/stream` sends, from `STREAM_MESSAGES` in the contracts crate.
 */
import { CONTRACTS_SOURCE, contracts } from "./contracts";
import { code, table } from "./markdown";

export const STREAM_SOURCE = `${CONTRACTS_SOURCE}/stream.rs`;

/** `<!-- generated:stream-messages -->` */
export function renderStreamRegion(): string {
  return table(
    ["`kind`", "Fields", "Meaning"],
    contracts().stream.map((entry) => [code(entry.kind), entry.fields.map(code).join(", ") || "—", entry.description]),
  );
}
