import assert from "node:assert/strict";
import test from "node:test";
import { pathMatches } from "./glob";

test("a glob matches nested files, a bare name, and nothing across a segment", () => {
  assert.equal(pathMatches("**/*.md", "README.md"), true);
  assert.equal(pathMatches("**/*.md", "docs/guide.md"), true);
  assert.equal(pathMatches("**/*.md", "docs/guide.mdx"), false);
  assert.equal(pathMatches("**/auth/**", "auth/login.ts"), true);
  assert.equal(pathMatches("**/auth/**", "src/auth/login.ts"), true);
  assert.equal(pathMatches("**/auth/**", "src/author.ts"), false);
  assert.equal(pathMatches("**/Dockerfile", "Dockerfile"), true);
  assert.equal(pathMatches("**/Dockerfile", "ops/Dockerfile"), true);
  assert.equal(pathMatches("**/Dockerfile.*", "ops/Dockerfile.dev"), true);
  assert.equal(pathMatches("**/Dockerfile.*", "Dockerfile"), false);
  assert.equal(pathMatches("package.json", "package.json"), true);
  assert.equal(pathMatches("package.json", "apps/web/package.json"), false);
  assert.equal(pathMatches("**/.env.*", ".env.local"), true);
  assert.equal(pathMatches("**/tests/**", "../tests/a.ts"), false);
});
