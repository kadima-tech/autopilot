import assert from "node:assert/strict";
import test from "node:test";
import { runBrief } from "./run-brief";

test("the brief tells a follow-up run what the platform did after the last one", () => {
  assert.equal(
    runBrief({
      status: "failed",
      error: "The work is committed on Studio but was not pushed.",
      prUrl: null,
      unpushed: { computer: "Studio", sha: "b660349714656cd1", refused: "workflow_scope" },
    }),
    [
      "",
      "",
      "## How the previous run ended (recorded by the platform)",
      "- It failed: The work is committed on Studio but was not pushed.",
      "- Its commits (b660349) exist only on Studio; the forge does not have them.",
      "- The forge refused them, and will again until this is fixed: The forge credential may not change GitHub Actions workflows (`.github/workflows/`). Reconnect GitHub with the `workflow` scope, or give the token that permission, then try the push again.",
      "- No pull request is open yet.",
      "Describe the state as this says it is: do not report work as pushed or a pull request as open unless it says so.",
    ].join("\n"),
  );
  const done = runBrief({ status: "completed", error: null, prUrl: "https://github.com/o/r/pull/7", unpushed: null });
  assert.match(done, /- It completed\.\n- Pull request: https:\/\/github\.com\/o\/r\/pull\/7\n/);
  assert.match(runBrief({ status: "failed", error: "x".repeat(2000), prUrl: null, unpushed: null }), /- It failed: x{600}\n/);
});
