import assert from "node:assert/strict";
import test from "node:test";
import { classifyChange } from "./classify";
import { defaultReviewPolicy, type ReviewPolicy } from "./policy";

const policy = defaultReviewPolicy();

function riskOf(paths: string[], rules: ReviewPolicy = policy) {
  return classifyChange(paths, rules);
}

test("docs, tests and copy are low risk", () => {
  for (const path of ["README.md", "docs/guide.mdx", "notes.txt", "src/app.test.ts", "src/app.spec.tsx", "tests/login.rs", "src/lib_test.rs", "locales/en.po", "copy/home.md"]) {
    const result = riskOf([path]);
    assert.equal(result.risk, "low", path);
    assert.equal(result.reasons[0]?.paths[0], path);
  }
});

test("application code that no rule names is medium risk", () => {
  const result = riskOf(["src/app.ts", "crates/api/src/main.rs"]);
  assert.equal(result.risk, "medium");
  assert.equal(result.reasons[0]?.ruleId, "application");
  assert.deepEqual(result.reasons[0]?.paths, ["src/app.ts", "crates/api/src/main.rs"]);
});

test("auth, security, migrations, infra, CI and dependencies are high risk", () => {
  const paths = [
    "src/auth/login.ts",
    "src/password.ts",
    ".env",
    "src/security.ts",
    "migrations/001_init.sql",
    "Dockerfile",
    "deploy/main.tf",
    ".github/workflows/ci.yml",
    "package.json",
    "pnpm-lock.yaml",
    "Cargo.toml",
  ];
  for (const path of paths) {
    assert.equal(riskOf([path]).risk, "high", path);
  }
});

test("a mixed change takes the highest risk, and the reasons name the files", () => {
  const result = riskOf(["README.md", "src/app.ts", "src/auth/session.ts"]);
  assert.equal(result.risk, "high");
  const auth = result.reasons.find((reason) => reason.ruleId === "auth");
  assert.deepEqual(auth?.paths, ["src/auth/session.ts"]);
  assert.ok(result.reasons.some((reason) => reason.risk === "low"));
  assert.ok(result.reasons.some((reason) => reason.ruleId === "application"));
});

test("a test under a high-risk directory stays high risk", () => {
  const result = riskOf(["src/auth/login.test.ts"]);
  assert.equal(result.risk, "high");
  assert.equal(result.reasons[0]?.ruleId, "auth");
});

test("no paths fail closed to high risk, unless the project says otherwise", () => {
  assert.equal(riskOf([]).risk, "high");
  assert.equal(riskOf([]).reasons[0]?.ruleId, "empty");
  assert.equal(riskOf([], { ...policy, failClosed: false }).risk, "medium");
});

test("a path that escapes its directory is high risk", () => {
  assert.equal(riskOf(["docs/../../secrets"]).risk, "high");
  assert.equal(riskOf(["docs/../../secrets"]).reasons[0]?.ruleId, "unsafe-path");
});

test("a project rule can raise a file, and an override can lower one", () => {
  const raised = riskOf(["src/billing/invoice.ts"], {
    ...policy,
    rules: [{ id: "billing", risk: "high", patterns: ["**/billing/**"], reason: "Billing needs a person." }],
  });
  assert.equal(raised.risk, "high");
  assert.equal(raised.reasons[0]?.ruleId, "billing");

  const lowered = riskOf(["src/auth/login.ts", "src/app.ts"], {
    ...policy,
    overrides: [{ pattern: "**/auth/**", risk: "low", reason: "Generated auth stubs." }],
  });
  assert.equal(lowered.risk, "medium", "the override lowers auth, and the application file remains");
  assert.equal(lowered.reasons.find((reason) => reason.ruleId === "override")?.risk, "low");

  const onlyAuth = riskOf(["src/auth/login.ts"], {
    ...policy,
    overrides: [{ pattern: "**/auth/**", risk: "low", reason: "Generated auth stubs." }],
  });
  assert.equal(onlyAuth.risk, "low");
});

test("two project rules at the same risk keep the earlier project's wording", () => {
  const result = riskOf(["src/billing/invoice.ts"], {
    ...policy,
    rules: [
      { id: "billing", risk: "high", patterns: ["**/billing/**"], reason: "Billing needs a person." },
      { id: "money", risk: "high", patterns: ["**/billing/**"], reason: "Money needs a person." },
    ],
  });
  assert.equal(result.reasons[0]?.ruleId, "billing");
});
