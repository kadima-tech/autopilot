import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import test from "node:test";
import { forgeGitAccessEnv, gitConfigEnv, openForgeGitAccess, sealForgeGitAccess, splitGitConfigEnv } from "./git-access";
import { sealedBoxPublicKey } from "./harness-credentials";

test("git config entries go after the ones the environment already has", () => {
  assert.deepEqual(gitConfigEnv([["a.b", "1"]]), { GIT_CONFIG_COUNT: "1", GIT_CONFIG_KEY_0: "a.b", GIT_CONFIG_VALUE_0: "1" });
  assert.deepEqual(gitConfigEnv([["a.b", "1"], ["c.d", ""]], { GIT_CONFIG_COUNT: "2" }), {
    GIT_CONFIG_COUNT: "4",
    GIT_CONFIG_KEY_2: "a.b",
    GIT_CONFIG_VALUE_2: "1",
    GIT_CONFIG_KEY_3: "c.d",
    GIT_CONFIG_VALUE_3: "",
  });
});

test("splitting an environment keeps its git config entries in order and the rest apart", () => {
  const env = { TOKEN: "t", GIT_CONFIG_COUNT: "12", GIT_CONFIG_KEY_11: "second", GIT_CONFIG_VALUE_11: "2", GIT_CONFIG_KEY_10: "first", GIT_CONFIG_VALUE_10: "1" };
  assert.deepEqual(splitGitConfigEnv(env), { env: { TOKEN: "t" }, config: [["first", "1"], ["second", "2"]] });
  // Re-added on another machine, the entries start after that machine's own.
  assert.deepEqual(forgeGitAccessEnv(splitGitConfigEnv(env), { GIT_CONFIG_COUNT: "1" }), {
    TOKEN: "t",
    GIT_CONFIG_COUNT: "3",
    GIT_CONFIG_KEY_1: "first",
    GIT_CONFIG_VALUE_1: "1",
    GIT_CONFIG_KEY_2: "second",
    GIT_CONFIG_VALUE_2: "2",
  });
});

test("a forge credential opens only with the runtime key it was sealed to", async () => {
  const secret = randomBytes(32).toString("base64url");
  const access = { env: { TOKEN: "tok" }, config: [["credential.helper", "x"]] as Array<[string, string]> };
  const sealed = await sealForgeGitAccess(access, await sealedBoxPublicKey(secret));
  assert.doesNotMatch(JSON.stringify(sealed), /tok/);
  assert.deepEqual(await openForgeGitAccess(sealed, secret), access);
  await assert.rejects(openForgeGitAccess(sealed, randomBytes(32).toString("base64url")));
});
