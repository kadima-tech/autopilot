import assert from "node:assert/strict";
import test from "node:test";
import { applyEnvFile, envFileCandidates, parseEnvFile } from "../env";

test("the API .env parser accepts comments, exports, quotes and values with equals", () => {
  const values = parseEnvFile(
    [
      "# GitHub OAuth App",
      "",
      "GITHUB_OAUTH_CLIENT_ID=Iv1.example",
      'export GITHUB_OAUTH_SCOPE="repo read:user"',
      "DATABASE_URL='postgres://user:pass@host/db?sslmode=disable'",
      "NOT A KEY=ignored",
      "NO_VALUE",
      "=orphan",
    ].join("\n"),
  );
  assert.deepEqual(values, {
    GITHUB_OAUTH_CLIENT_ID: "Iv1.example",
    GITHUB_OAUTH_SCOPE: "repo read:user",
    DATABASE_URL: "postgres://user:pass@host/db?sslmode=disable",
  });
});

test("a .env file never overwrites a variable the launcher exported", () => {
  const env: NodeJS.ProcessEnv = { GITHUB_OAUTH_CLIENT_ID: "from-shell" };
  const applied = applyEnvFile(
    "GITHUB_OAUTH_CLIENT_ID=from-file\nGITHUB_OAUTH_SCOPE=public_repo\n",
    env,
  );
  assert.deepEqual(applied, ["GITHUB_OAUTH_SCOPE"]);
  assert.equal(env.GITHUB_OAUTH_CLIENT_ID, "from-shell");
  assert.equal(env.GITHUB_OAUTH_SCOPE, "public_repo");
});

test("an empty launcher variable does not hide the .env value", () => {
  const env: NodeJS.ProcessEnv = { GITHUB_OAUTH_CLIENT_ID: "" };
  const applied = applyEnvFile("GITHUB_OAUTH_CLIENT_ID=Iv1.fromfile\n", env);
  assert.deepEqual(applied, ["GITHUB_OAUTH_CLIENT_ID"]);
  assert.equal(env.GITHUB_OAUTH_CLIENT_ID, "Iv1.fromfile");
});

test("the API looks for .env in the working directory and the checkout root", () => {
  const candidates = envFileCandidates("/tmp/run", "/tmp/checkout/apps/api/src");
  assert.deepEqual(candidates, ["/tmp/run/.env", "/tmp/checkout/.env"]);
});
