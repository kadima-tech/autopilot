import assert from "node:assert/strict";
import { test } from "node:test";
import { DesignArtifactSchema, type DesignStage } from "@autopilot/contracts";
import { designArtifactTemplate, designOutputContract, expectedArtifactFormat } from "./design-artifact-contract";

const RUNS: Array<[DesignStage, string]> = [
  ["brief", "annotated-spec"],
  ["critique", "annotated-spec"],
  ["directions", "html-prototype"],
  ["spec", "annotated-spec"],
  ["spec", "html-prototype"],
];

test("every stage template is itself a valid artifact, so the example cannot drift from the schema", () => {
  for (const [stage, mode] of RUNS) {
    const template = designArtifactTemplate(stage, expectedArtifactFormat(stage, mode));
    const parsed = DesignArtifactSchema.safeParse(template);
    assert.ok(parsed.success, `${stage}/${mode}: ${JSON.stringify(parsed.error?.issues)}`);
  }
});

test("only an html-prototype spec is html", () => {
  assert.equal(expectedArtifactFormat("spec", "html-prototype"), "html");
  assert.equal(expectedArtifactFormat("spec", "annotated-spec"), "markdown");
  assert.equal(expectedArtifactFormat("directions", "html-prototype"), "markdown");
});

test("the directions contract shows every field the platform checks", () => {
  const contract = designOutputContract("directions", "markdown");
  for (const key of ["tradeoffs", "bestFor", "impact", "options", "html", "annotations", '"kind": "directions"', '"format": "markdown"']) {
    assert.ok(contract.includes(key), `missing ${key}`);
  }
  assert.match(contract, /never an object keyed by section/);
});

test("an html spec contract requires annotations; a markdown brief does not", () => {
  const spec = designArtifactTemplate("spec", "html");
  assert.ok(Array.isArray(spec.annotations) && spec.annotations.length > 0);
  assert.equal(designArtifactTemplate("brief", "markdown").annotations, undefined);
  assert.match(designOutputContract("spec", "html"), /annotations is a non-empty list/);
});
