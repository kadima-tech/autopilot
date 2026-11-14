import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { applyProfile } from "./profile";

test("a refresh-token login in a profile snapshot is refused before it is written", async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-profile-"));
  try {
    for (const [file, content] of [
      ["auth.json", JSON.stringify({ tokens: { access_token: "a", refresh_token: "r" } })],
      [".credentials.json", JSON.stringify({ claudeAiOauth: { refreshToken: "r" } })],
    ]) {
      await assert.rejects(
        applyProfile(dir, { configDirEnv: null, subdir: null, files: { [file]: content } }, "scratch"),
        /refresh tokens.*CLAUDE_CODE_OAUTH_TOKEN/s,
      );
    }
    // Ordinary configuration still materialises.
    const env = await applyProfile(
      dir,
      { configDirEnv: "CODEX_HOME", subdir: null, files: { "config.toml": 'model = "x"\n' } },
      "scratch",
    );
    assert.equal(env.CODEX_HOME, path.join(dir, ".autopilot", "autopilot", "harness-config"));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
