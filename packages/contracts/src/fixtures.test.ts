import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { generatedFixtures } from "../scripts/fixtures";

// crates/contracts reads these files. A change here regenerates them (and
// ports the change to crates/contracts) in the same commit.
for (const { file, contents } of generatedFixtures()) {
  test(`${path.basename(file)} is current`, () => {
    assert.ok(
      readFileSync(file, "utf8") === contents,
      `${path.relative(process.cwd(), file)} is stale: run \`pnpm --filter @autopilot/contracts fixtures\` and port the change to crates/contracts`,
    );
  });
}
