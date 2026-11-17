import assert from "node:assert/strict";
import test from "node:test";
import { claudeModelLabel, parseClaudeCliModels } from "./module";

test("a name that already carries its version is kept", () => {
  assert.equal(claudeModelLabel("Opus 5.5", "For complex work and everyday tasks", "claude-opus-5-5"), "Opus 5.5");
  assert.equal(claudeModelLabel("Sonnet (1M context)", "Sonnet 4.6 with a long context", "claude-sonnet-4-6"), "Sonnet (1M context)");
});

test("a bare family name takes the version its description leads with", () => {
  assert.equal(claudeModelLabel("Opus", "Opus 4.7 · Most capable for complex work", "claude-opus-5-5"), "Opus 4.7");
  assert.equal(claudeModelLabel("Haiku", "Haiku 4 for quick answers", null), "Haiku 4");
});

test("otherwise a bare family name takes the version of the resolved model", () => {
  assert.equal(claudeModelLabel("Opus", "Most capable for complex work", "claude-opus-5-5"), "Opus 5.5");
  assert.equal(claudeModelLabel("Haiku", null, "claude-haiku-4-5-20251001"), "Haiku 4.5");
  assert.equal(claudeModelLabel("opus", null, "claude-opus-5-5"), "Opus 5.5");
  assert.equal(claudeModelLabel("Opus", "Opusculum", "claude-opus-5"), "Opus 5");
});

test("a name with no version to be found is left as it is", () => {
  assert.equal(claudeModelLabel("Opus", null, null), "Opus");
  assert.equal(claudeModelLabel("Opus", "Most capable", "opus"), "Opus");
  assert.equal(claudeModelLabel("Opus", null, "claude-3-5-sonnet-20241022"), "Opus");
  // An alias that is not the family itself is not renamed after the model behind it.
  assert.equal(claudeModelLabel("Best", null, "claude-opus-5-5"), "Best");
});

test("an older Claude Code's bare names are listed with their versions", () => {
  assert.deepEqual(
    parseClaudeCliModels({
      models: [
        { value: "default", resolvedModel: "claude-opus-4-7", displayName: "Default (recommended)", description: "Opus 4.7" },
        { value: "opus", resolvedModel: "claude-opus-4-7", displayName: "Opus", description: "Opus 4.7 · Most capable for complex work" },
        { value: "sonnet", resolvedModel: "claude-sonnet-4-6", displayName: "Sonnet", description: "Best for everyday tasks" },
        { value: "haiku", resolvedModel: "claude-haiku-4-5-20251001" },
      ],
    }),
    [
      { id: "opus", label: "Opus 4.7", description: "Opus 4.7 · Most capable for complex work" },
      { id: "sonnet", label: "Sonnet 4.6", description: "Best for everyday tasks" },
      { id: "haiku", label: "Haiku 4.5" },
    ],
  );
});
