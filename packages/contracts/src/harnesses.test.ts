import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import {
  BROKER_PROVIDER_DEFAULTS,
  HARNESS_CATALOG,
  HARNESS_CREDENTIAL_SPECS,
  HARNESS_DEFINITIONS,
  SUBSCRIPTION_HARNESSES,
  harnessByName,
  harnessCredentialMethods,
  harnessFallbackOrder,
  refreshTokenLoginFile,
} from "./index";

test("every harness is declared once, and its adapter and aliases are unique", () => {
  const ids = HARNESS_DEFINITIONS.map((definition) => definition.id);
  assert.equal(new Set(ids).size, ids.length);
  const names = HARNESS_DEFINITIONS.flatMap((definition) => [definition.id, ...(definition.aliases ?? [])]);
  assert.equal(new Set(names).size, names.length, "an alias never names two harnesses");
  const adapters = HARNESS_DEFINITIONS.flatMap((definition) => (definition.adapter ? [definition.adapter] : []));
  assert.equal(new Set(adapters).size, adapters.length);
  assert.deepEqual(HARNESS_CATALOG.map((spec) => spec.id), ids, "the catalog is the registry");
});

test("each credential method declares what its storage needs", () => {
  for (const method of harnessCredentialMethods()) {
    assert.ok(method.label && method.description, `${method.id} is described`);
    if (method.storage === "vault") {
      assert.ok(method.kind && method.envVar, `${method.id} names its vault kind and variable`);
    } else {
      assert.ok(method.broker?.tokenEndpoint && method.broker.clientId, `${method.id} names its OAuth client`);
      assert.equal(method.billing, "subscription");
    }
    if (method.signIn) {
      assert.ok(method.signIn.command.length > 0 && method.signIn.homeEnv);
      assert.ok(
        method.signIn.outputPattern || (method.signIn.loginFile && method.signIn.fields?.secret.length),
        `${method.id} says where its sign-in leaves the credential`,
      );
    }
  }
  const ids = harnessCredentialMethods().map((method) => method.id);
  assert.equal(new Set(ids).size, ids.length);
});

test("the old tables are derived from the harness modules", () => {
  const vaultHarnesses = HARNESS_DEFINITIONS.filter((definition) =>
    (definition.credentials ?? []).some((method) => method.storage === "vault"),
  ).map((definition) => definition.id);
  assert.deepEqual(HARNESS_CREDENTIAL_SPECS.map((spec) => spec.harnessId), vaultHarnesses);
  const brokerHarnesses = HARNESS_DEFINITIONS.filter((definition) =>
    (definition.credentials ?? []).some((method) => method.storage === "broker"),
  ).map((definition) => definition.id);
  assert.deepEqual([...SUBSCRIPTION_HARNESSES], brokerHarnesses);
  assert.deepEqual(Object.keys(BROKER_PROVIDER_DEFAULTS), brokerHarnesses);
  assert.deepEqual(harnessFallbackOrder().slice(0, 3), ["claude", "codex", "opencode"], "ranked harnesses lead");
});

test("other tools' names and login files resolve through the modules", () => {
  assert.equal(harnessByName("Claude-Code")?.id, "claude");
  assert.equal(harnessByName("grok-build")?.id, "grok");
  assert.equal(harnessByName("nope"), null);
  assert.equal(refreshTokenLoginFile("/home/me/.claude/.credentials.json"), "claude");
  assert.ok(refreshTokenLoginFile("auth.json"));
  assert.equal(refreshTokenLoginFile("settings.json"), null);
});

test("shared code names no harness: only its own module does", () => {
  const root = path.resolve(import.meta.dirname, "../../..");
  const ids = HARNESS_DEFINITIONS.filter((definition) => definition.adapter).map((definition) => definition.id);
  const pattern = `["'](${ids.join("|")})["']`;
  let out = "";
  try {
    out = execFileSync(
    "git",
    [
      "grep",
      "-nE",
      pattern,
      "--",
      "packages/contracts/src",
      "apps/api/src",
      "workers/runtime-agent/src",
      // A harness's worker module and its adapter are where its name belongs.
      ":!workers/runtime-agent/src/harness-modules/**",
      ":!workers/runtime-agent/src/adapters/**",
      ":!*.test.ts",
      ":!packages/contracts/src/harnesses/**",
      ":!packages/contracts/src/fixtures/**",
      // Demo seed data for a fresh install, not harness logic.
      ":!apps/api/src/seed.ts",
    ],
    { cwd: root, encoding: "utf8" },
    );
  } catch (err) {
    // git grep exits 1 when nothing matches: that is the passing case.
    if ((err as { status?: number }).status !== 1) throw err;
  }
  assert.equal(out.trim(), "", `harness ids in shared code:\n${out}`);
});

test("the native app names no harness outside its tests", () => {
  const root = path.resolve(import.meta.dirname, "../../..");
  const ids = HARNESS_DEFINITIONS.filter((definition) => definition.adapter).map((definition) => definition.id);
  let out = "";
  try {
    out = execFileSync(
      "git",
      ["grep", "-nE", `"(${ids.join("|")})"`, "--", "apps/native/shared/src", "apps/native/engineering/src", "apps/native/ui/src", "apps/native/chat/src"],
      { cwd: root, encoding: "utf8" },
    );
  } catch (err) {
    if ((err as { status?: number }).status !== 1) throw err;
  }
  // Rust tests live in the same file below `#[cfg(test)]`; only code above it counts.
  const testStart = new Map<string, number>();
  const offending = out
    .split("\n")
    .filter(Boolean)
    .filter((line) => {
      const [file, lineNo] = line.split(":");
      if (!testStart.has(file!)) {
        const lines = readFileSync(path.join(root, file!), "utf8").split("\n");
        const index = lines.findIndex((text) => text.includes("#[cfg(test)]"));
        testStart.set(file!, index < 0 ? Number.POSITIVE_INFINITY : index + 1);
      }
      return Number(lineNo) < testStart.get(file!)!;
    });
  assert.deepEqual(offending, [], "native code reads harnesses from their served definitions");
});
