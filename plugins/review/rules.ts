import type { ReviewRisk } from "./model";

/** A file rule. The package takes the highest matching risk. */
export interface RiskRule {
  id: string;
  risk: ReviewRisk;
  patterns: string[];
  reason: string;
}

/**
 * Built-in rules, most specific high-risk groups first so a tie at the same
 * level keeps the earlier reason. A file that matches nothing here is
 * application logic (medium). A project adds rules; it does not have to copy
 * these. An override is the way to lower one of them.
 */
export const DEFAULT_RISK_RULES: readonly RiskRule[] = [
  {
    id: "auth",
    risk: "high",
    reason: "Authentication and secret-handling files can expose or bypass access control.",
    patterns: [
      "**/auth/**",
      "**/authentication/**",
      "**/authorization/**",
      "**/oauth/**",
      "**/*oauth*",
      "**/*password*",
      "**/*credential*",
      "**/*secret*",
      "**/.env",
      "**/.env.*",
    ],
  },
  {
    id: "security",
    risk: "high",
    reason: "Security-sensitive files need a person.",
    patterns: ["**/security/**", "**/*security*"],
  },
  {
    id: "migrations",
    risk: "high",
    reason: "Schema and migration files change stored data.",
    patterns: ["**/migrations/**", "**/migration/**", "**/*.sql"],
  },
  {
    id: "infra",
    risk: "high",
    reason: "Infrastructure files change how the product is deployed and run.",
    patterns: [
      "**/Dockerfile",
      "**/Dockerfile.*",
      "**/docker-compose.yml",
      "**/docker-compose.yaml",
      "**/docker-compose.*.yml",
      "**/docker-compose.*.yaml",
      "**/*.tf",
      "**/terraform/**",
      "**/k8s/**",
      "**/helm/**",
      "**/infra/**",
      "**/pulumi/**",
      "**/fly.toml",
    ],
  },
  {
    id: "ci",
    risk: "high",
    reason: "CI and workflow files change how changes are built and merged.",
    patterns: [
      "**/.github/workflows/**",
      "**/.github/actions/**",
      "**/.gitlab-ci.yml",
      "**/Jenkinsfile",
      "**/.circleci/**",
    ],
  },
  {
    id: "dependencies",
    risk: "high",
    reason: "Dependency manifests and lockfiles change what the product runs.",
    patterns: [
      "**/package.json",
      "**/pnpm-lock.yaml",
      "**/pnpm-workspace.yaml",
      "**/package-lock.json",
      "**/yarn.lock",
      "**/bun.lock",
      "**/Cargo.toml",
      "**/Cargo.lock",
      "**/go.mod",
      "**/go.sum",
      "**/Gemfile",
      "**/Gemfile.lock",
      "**/requirements.txt",
      "**/requirements-*.txt",
      "**/pyproject.toml",
      "**/poetry.lock",
      "**/composer.json",
      "**/composer.lock",
    ],
  },
  {
    id: "tests",
    risk: "low",
    reason: "Tests do not change production behaviour on their own.",
    patterns: [
      "**/*.test.ts",
      "**/*.test.tsx",
      "**/*.test.js",
      "**/*.test.jsx",
      "**/*.spec.ts",
      "**/*.spec.tsx",
      "**/*.spec.js",
      "**/*.spec.jsx",
      "**/*.test.rs",
      "**/*_test.rs",
      "**/tests/**",
      "**/__tests__/**",
      "**/test/**",
    ],
  },
  {
    id: "docs",
    risk: "low",
    reason: "Documentation and text do not change production behaviour on their own.",
    patterns: ["**/*.md", "**/*.mdx", "**/*.txt", "**/*.rst", "**/docs/**"],
  },
  {
    id: "copy",
    risk: "low",
    reason: "Copy and translations do not change production behaviour on their own.",
    patterns: ["**/locales/**", "**/locale/**", "**/i18n/**", "**/*.po", "**/*.pot", "**/copy/**"],
  },
];

export const APPLICATION_REASON =
  "No low-risk or high-risk rule matches, so this is treated as application logic.";

export const EMPTY_REASON =
  "No changed paths were supplied, so the change cannot be classified from its files.";

export const UNSAFE_PATH_REASON = "A path escapes its directory, so the change is treated as high risk.";
