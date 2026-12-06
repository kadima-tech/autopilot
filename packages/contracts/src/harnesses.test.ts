import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import {
  brokerProviderDefaults,
  HARNESS_CATALOG,
  harnessCredentialSpecs,
  HARNESS_DEFINITIONS,
  subscriptionHarnesses,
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
  assert.deepEqual(harnessCredentialSpecs().map((spec) => spec.harnessId), vaultHarnesses);
  const brokerHarnesses = HARNESS_DEFINITIONS.filter((definition) =>
    (definition.credentials ?? []).some((method) => method.storage === "broker"),
  ).map((definition) => definition.id);
  assert.deepEqual(subscriptionHarnesses(), brokerHarnesses);
  assert.deepEqual(brokerHarnesses.filter((id) => brokerProviderDefaults(id) !== null), brokerHarnesses);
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

/** Lines under `paths` that match `pattern`, untracked files included; "" when none do. */
function grepSource(pattern: string, paths: string[]): string {
  const root = path.resolve(import.meta.dirname, "../../..");
  try {
    return execFileSync("git", ["grep", "--untracked", "-nE", pattern, "--", ...paths], { cwd: root, encoding: "utf8" }).trim();
  } catch (err) {
    // git grep exits 1 when nothing matches: that is the passing case.
    if ((err as { status?: number }).status !== 1) throw err;
    return "";
  }
}

const drivenIds = () => HARNESS_DEFINITIONS.filter((definition) => definition.adapter).map((definition) => definition.id);
const quoted = (ids: string[]) => `["'](${ids.join("|")})["']`;

test("shared code names no harness: only its own plugin does", () => {
  const out = grepSource(quoted(drivenIds()), [
    "packages/contracts/src",
    "packages/plugin-api/src",
    "apps/plugin-host/src",
    ":!*.test.ts",
    ":!packages/contracts/src/fixtures/**",
    // Demo seed data for a fresh install, not harness logic.
    ":!packages/contracts/src/database/seed-project.json",
  ]);
  assert.equal(out, "", `harness ids in shared code:\n${out}`);
});

test("a harness plugin names no other harness", () => {
  const ids = drivenIds();
  for (const id of ids) {
    const out = grepSource(quoted(ids.filter((other) => other !== id)), [`plugins/harness-${id}`, `apps/worker/plugins/harness-${id}`, ":!*.test.ts"]);
    assert.equal(out, "", `plugins/harness-${id} names another harness:\n${out}`);
  }
  const others = grepSource(quoted(ids), ["plugins", ":!plugins/harness-*/**", ":!*.test.ts"]);
  assert.equal(others, "", `harness ids in a plugin that is not a harness:\n${others}`);
});

/** Rust lines under `paths` that match `pattern`, above each file's `#[cfg(test)]` (Rust tests share the file). */
function rustCodeMatches(pattern: string, paths: string[]): string[] {
  const root = path.resolve(import.meta.dirname, "../../..");
  const testStart = new Map<string, number>();
  return grepSource(pattern, paths)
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
}

test("the native app names no harness outside its tests", () => {
  const offending = rustCodeMatches(`"(${drivenIds().join("|")})"`, ["apps/native/shared/src", "apps/native/engineering/src", "apps/native/ui/src", "apps/native/chat/src", "apps/native/plugin/src", "apps/native/kit/src", "apps/native/plugins"]);
  assert.deepEqual(offending, [], "native code reads harnesses from their served definitions");
});

test("the worker names no harness outside its harness plugins", () => {
  const offending = rustCodeMatches(`"(${drivenIds().join("|")})"`, ["apps/worker/src", "apps/worker/kit/src"]);
  assert.deepEqual(offending, [], "the worker's shared code reaches harnesses through their plugins");
});
