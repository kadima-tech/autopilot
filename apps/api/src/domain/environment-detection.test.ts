import assert from "node:assert/strict";
import test from "node:test";
import { detectEnvironments, environmentKindForName, readWorkflow, tagMatches } from "./environment-detection";
import type { DeploymentSignals } from "./providers/deployments";

function signals(overrides: Partial<DeploymentSignals> = {}): DeploymentSignals {
  return {
    defaultBranch: "main",
    branches: ["main"],
    environments: [],
    deployments: [],
    workflows: [],
    tags: [],
    releases: [],
    configFiles: [],
    ...overrides,
  };
}

const DEPLOY = `name: Deploy
on:
  push:
    branches: [main]
jobs:
  ship:
    runs-on: ubuntu-latest
    environment: production
    steps:
      - run: flyctl deploy
`;

const CI = `name: CI
on:
  pull_request:
  push:
    branches: [main]
jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - run: pnpm test
`;

test("environment names map to kinds, and unknown names stay unknown", () => {
  assert.equal(environmentKindForName("Production"), "production");
  assert.equal(environmentKindForName("prod-eu"), "production");
  assert.equal(environmentKindForName("Staging"), "staging");
  assert.equal(environmentKindForName("Preview"), "preview");
  assert.equal(environmentKindForName("sandbox-7"), null);
});

test("a workflow's triggers, environments and deploy intent are read", () => {
  const reading = readWorkflow({ path: ".github/workflows/deploy.yml", content: DEPLOY });
  assert.equal(reading.name, "Deploy");
  assert.equal(reading.deploys, true);
  assert.deepEqual(reading.environments, ["production"]);
  assert.deepEqual(reading.pushBranches, ["main"]);
  const ci = readWorkflow({ path: ".github/workflows/ci.yml", content: CI });
  assert.equal(ci.deploys, false);
  const tags = readWorkflow({
    path: ".github/workflows/release.yml",
    content: "name: Release\non:\n  push:\n    tags:\n      - 'v*'\njobs:\n  x:\n    steps:\n      - run: echo\n",
  });
  assert.deepEqual(tags.pushTags, ["v*"]);
  assert.equal(tags.deploys, true);
});

test("deployment records make a high-confidence production that is read from deployments", () => {
  const found = detectEnvironments(
    signals({
      environments: ["production"],
      deployments: [
        { environment: "production", sha: "abc1234", ref: "main", state: "success", createdAt: "2026-11-10T10:00:00Z", url: "https://app.test" },
      ],
      workflows: [{ path: ".github/workflows/deploy.yml", content: DEPLOY }],
    }),
  );
  const production = found.find((item) => item.kind === "production");
  assert.ok(production);
  assert.equal(production.confidence, "high");
  assert.equal(production.flow.readFrom, "deployment");
  assert.equal(production.flow.deployment, "production");
  assert.equal(production.flow.workflow, "deploy.yml");
  assert.equal(production.url, "https://app.test");
  assert.ok(production.evidence.length >= 2, "the workflow corroborates the deployments");
});

test("a release workflow on version tags is production, read from its tags", () => {
  const found = detectEnvironments(
    signals({
      workflows: [
        {
          path: ".github/workflows/release.yml",
          content: "name: Release\non:\n  push:\n    tags: ['v*']\njobs:\n  x:\n    steps:\n      - run: echo\n",
        },
      ],
      tags: [{ name: "v1.2.0", sha: "abc", date: "2026-11-01T00:00:00Z" }],
    }),
  );
  assert.equal(found.length, 1);
  const [production] = found;
  assert.equal(production?.kind, "production");
  assert.equal(production?.flow.workflow, "release.yml");
  assert.equal(production?.flow.tag, "v*");
  assert.equal(production?.confidence, "high");
});

test("plain CI is not a deployment, and nothing is invented without signals", () => {
  assert.deepEqual(detectEnvironments(signals({ workflows: [{ path: ".github/workflows/ci.yml", content: CI }] })), []);
  assert.deepEqual(detectEnvironments(signals()), []);
});

test("branch conventions and hosting config are low-confidence production readings", () => {
  const [branch] = detectEnvironments(signals({ branches: ["main", "production"] }));
  assert.equal(branch?.confidence, "low");
  assert.equal(branch?.flow.readFrom, "branch");
  assert.equal(branch?.flow.branch, "production");
  const [config] = detectEnvironments(signals({ configFiles: ["fly.toml"] }));
  assert.equal(config?.confidence, "low");
  assert.match(config?.source ?? "", /Fly\.io/);
});

test("staging and preview deployments are found beside production", () => {
  const found = detectEnvironments(
    signals({
      environments: ["Production", "Staging", "Preview"],
      deployments: [
        { environment: "Staging", sha: "s1", ref: "staging", state: "success", createdAt: "2026-11-10T10:00:00Z", url: null },
      ],
    }),
  );
  assert.deepEqual(found.map((item) => item.kind), ["production", "staging", "preview"]);
  assert.equal(found[0]?.confidence, "medium");
  assert.equal(found[1]?.confidence, "high");
});

test("tag patterns match release tags", () => {
  assert.equal(tagMatches("v*", "v1.2.0"), true);
  assert.equal(tagMatches("v*", "nightly"), false);
  assert.equal(tagMatches(null, "1.4.0"), true);
  assert.equal(tagMatches("release-*", "release-2026-11"), true);
});
