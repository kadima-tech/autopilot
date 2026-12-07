/**
 * The messages `/api/stream` sends, read from the `StreamMessage` union in the
 * TypeScript API's event store.
 */
import ts from "typescript";
import { code, table } from "./markdown";
import { flat, jsDoc, parse, propertyName } from "./tsdoc";

export const STREAM_SOURCE = "apps/plugin-host/src/domain/store.ts";

interface StreamKind {
  kind: string;
  fields: string[];
  doc: string;
}

/** Members of `type StreamMessage = A | B | …`, following named interfaces declared in the same file. */
export function streamKinds(): StreamKind[] {
  const source = parse(STREAM_SOURCE);
  const interfaces = new Map<string, ts.InterfaceDeclaration>();
  let union: ts.TypeNode | null = null;
  for (const statement of source.statements) {
    if (ts.isInterfaceDeclaration(statement)) interfaces.set(statement.name.text, statement);
    if (ts.isTypeAliasDeclaration(statement) && statement.name.text === "StreamMessage") union = statement.type;
  }
  if (!union || !ts.isUnionTypeNode(union)) throw new Error(`${STREAM_SOURCE}: no StreamMessage union`);
  const kinds: StreamKind[] = [];
  for (const member of union.types) {
    let elements: readonly ts.TypeElement[] = [];
    let doc = "";
    if (ts.isTypeLiteralNode(member)) elements = member.members;
    else if (ts.isTypeReferenceNode(member)) {
      const declaration = interfaces.get(member.typeName.getText());
      if (!declaration) throw new Error(`${STREAM_SOURCE}: StreamMessage member ${member.getText()} is not declared in this file`);
      elements = declaration.members;
      doc = jsDoc(declaration);
    }
    const props = elements.filter(ts.isPropertySignature);
    const kindProp = props.find((p) => p.name && propertyName(p.name) === "kind");
    const kind = kindProp?.type && ts.isLiteralTypeNode(kindProp.type) && ts.isStringLiteral(kindProp.type.literal) ? kindProp.type.literal.text : null;
    if (!kind) throw new Error(`${STREAM_SOURCE}: StreamMessage member ${member.getText()} has no literal kind`);
    const fields = props
      .filter((p) => p !== kindProp && !(p.type && /undefined$/.test(flat(p.type.getText()))))
      .map((p) => `${propertyName(p.name)}${p.questionToken ? "?" : ""}`);
    kinds.push({ kind, fields, doc });
  }
  return kinds;
}

/** `<!-- generated:stream-messages -->` */
export function renderStreamRegion(): string {
  return table(
    ["`kind`", "Fields", "Meaning"],
    streamKinds().map((entry) => [code(entry.kind), entry.fields.map(code).join(", ") || "—", entry.doc]),
  );
}
