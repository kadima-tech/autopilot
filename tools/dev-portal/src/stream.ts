import { contracts } from "./contracts";
import { code, table } from "./markdown";

export function renderStreamRegion(): string {
  return table(
    ["`kind`", "Fields", "Meaning"],
    contracts().stream.map((entry) => [code(entry.kind), entry.fields.map(code).join(", ") || "—", entry.description]),
  );
}
