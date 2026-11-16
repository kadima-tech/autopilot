import { existsSync } from "node:fs";
import { writeFile } from "node:fs/promises";
import { applyProfile } from "../../workers/runtime-agent/src/profile";
import {
  claudeAmbientConfigDir,
  claudeAppStateFile,
  claudeConfigDir,
  claudeRunConfigEnv,
} from "./claude-credentials";
import { openshellEnabled } from "../../workers/runtime-agent/src/openshell";
import { agentToolEnv } from "../../workers/runtime-agent/src/tools";
import { claudeApprovalSettings } from "./approvals";
import {
  extraArgs,
  failMessage,
  finalizeRun,
  listSetting,
  runHarness,
  setting,
  harnessBinary,
  harnessModel,
} from "../../workers/runtime-agent/src/adapters/shared";
import { credentialEnv, isolatedHome, linkInto, vaultCredential } from "../../workers/runtime-agent/src/adapters/shared";
import path from "node:path";
import type { Adapter, AdapterContext } from "../../workers/runtime-agent/src/adapters/types";

/** Permission presets that never stop to ask a human. */
const NON_INTERACTIVE_PERMISSION_MODES = new Set(["acceptEdits", "bypassPermissions", "dontAsk", "plan"]);

/**
 * Claude Code.
 *
 * Non-interactive shape: `claude -p <prompt> --output-format stream-json
 * --verbose`. The event stream is chat-shaped rather than tool-shaped:
 * assistant messages carry content blocks, so text and tool calls are two
 * blocks of one message.
 *
 * `--verbose` is not optional: Claude Code refuses stream-json without it.
 */
export const runClaude: Adapter = async (ctx: AdapterContext) => {
  const binary = harnessBinary("claude", "claude");
  // Claude takes the rules as a real system prompt, so the task message carries
  // only the task and the rules still lead the session.
  const prompt = ctx.prompt.task;
  const systemPrompt = ctx.prompt.system;
  // Approvals are decided by the control plane before the run starts. A stored
  // profile may still carry an old interactive preset (manual/auto); ignore it
  // rather than queueing a run that can only stop for a prompt nobody can see.
  const configured = setting(ctx, "permissionMode");
  const permissionMode = openshellEnabled(ctx)
    ? "bypassPermissions"
    : configured && NON_INTERACTIVE_PERMISSION_MODES.has(configured)
      ? configured
      : "acceptEdits";
  const model = harnessModel(ctx, "claude");
  const allowed = listSetting(ctx, "allowedTools");
  const disallowed = listSetting(ctx, "disallowedTools");

  const args = [
    "-p",
    prompt,
    // `--resume` continues that conversation; without it Claude starts fresh.
    ...(ctx.resumeSessionId ? ["--resume", ctx.resumeSessionId] : []),
    "--append-system-prompt",
    systemPrompt,
    "--output-format",
    "stream-json",
    "--verbose",
    "--permission-mode",
    permissionMode,
  ];
  if (model) args.push("--model", model);
  if (allowed.length) args.push("--allowedTools", ...allowed);
  if (disallowed.length) args.push("--disallowedTools", ...disallowed);
  args.push(...extraArgs(ctx));

  // Claude keeps credentials and account state in its config dir. A profile
  // must use the sign-in that belongs to the directory it was imported from,
  // not the machine's ambient `~/.claude` login — otherwise selecting a work
  // profile silently runs as the personal account.
  //
  // When the profile carries a vault credential, the token is the account. No
  // ambient credential file is linked and no keychain store is named, so the
  // machine's login cannot silently replace the profile.
  const usingVault = vaultCredential(ctx);
  const ambient = claudeAmbientConfigDir();
  // A profile imported on another machine has no local source directory; fall
  // back to the ambient login rather than starting a run with no sign-in.
  const profileSource = ctx.profile?.sourcePath ? claudeConfigDir(ctx.profile.sourcePath) : null;
  const credentialSource = path.resolve(
    profileSource && existsSync(profileSource) ? profileSource : ambient,
  );
  const credentials = usingVault
    ? []
    : [
        { from: claudeAppStateFile(credentialSource) },
        // The snapshot already carries settings.json when it came from a profile;
        // only a settings-only (or no-profile) run inherits the ambient one.
        ...(ctx.profile?.sourcePath ? [] : [{ from: path.join(credentialSource, "settings.json") }]),
      ];
  const { home } = await isolatedHome(ctx, "claude-home", credentials);
  const profileEnv = ctx.profile ? await applyProfile(ctx.worktree, ctx.profile, ctx.workspaceKind) : {};
  const toolEnv = await agentToolEnv(ctx);
  // Headless Claude denies any command outside its allowlist. The hook asks
  // Autopilot instead, which allows known-safe calls and asks the user for the rest.
  const approvals = permissionMode === "bypassPermissions" ? null : claudeApprovalSettings(ctx);
  if (approvals) {
    const settingsFile = path.join(home, "autopilot-approvals.json");
    await writeFile(settingsFile, JSON.stringify(approvals), "utf8");
    args.push("--settings", settingsFile);
  }
  const configDir = profileEnv.CLAUDE_CONFIG_DIR ?? home;
  const linked = usingVault ? [] : await linkInto(configDir, credentials);
  if (linked.length) ctx.emit("run.progress", { message: `Claude credentials linked: ${linked.join(", ")}` });
  if (usingVault) {
    ctx.emit("run.progress", {
      message: `Using the profile credential ${ctx.credential!.envVar}; no local Claude sign-in is read.`,
    });
  }

  // The snapshot holds the run's config; the credential store stays on the
  // account directory it was imported from, so a profile uses the right login
  // without copying the secret into the worktree. In credential mode the
  // token env var is the only account input.
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...profileEnv,
    ...toolEnv,
    ...credentialEnv(ctx),
    ...claudeRunConfigEnv(configDir, usingVault ? configDir : credentialSource),
    XDG_CACHE_HOME: env_or(process.env.XDG_CACHE_HOME, home),
    NO_COLOR: "1",
    CI: "1",
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
  };

  ctx.emit("run.progress", { message: `Starting Claude Code (${model ?? "default model"})`, step: 1, total: 3 });

  let lastText = "";
  let lastError = "";
  let toolCalls = 0;

  const onLine = (line: string) => {
    let event: any;
    try {
      event = JSON.parse(line);
    } catch {
      return;
    }

    if (event.type === "system" && event.subtype === "init") {
      const sessionId = String(event.session_id ?? "");
      if (sessionId) {
        ctx.emit("session.started", { sessionId, resumable: true, resumed: Boolean(ctx.resumeSessionId) });
      }
      ctx.emit("run.progress", {
        message: `Claude session ${sessionId.slice(0, 8)} · ${event.permissionMode ?? permissionMode}`,
      });
      return;
    }

    if (event.type === "assistant") {
      const blocks = event.message?.content ?? [];
      for (const block of blocks) {
        const thinking = block.thinking ?? block.text;
        if ((block.type === "thinking" || block.type === "reasoning") && String(thinking ?? "").trim()) {
          ctx.emit("agent.thinking", { text: String(thinking) });
        } else if (block.type === "text" && String(block.text ?? "").trim()) {
          lastText = String(block.text);
          ctx.emit("agent.message", { text: lastText });
        } else if (block.type === "tool_use") {
          toolCalls += 1;
          ctx.emit("tool.call", { name: String(block.name ?? "tool"), args: block.input ?? {}, ok: true, output: "" });
        }
      }
      return;
    }

    if (event.type === "user") {
      // Tool results come back as user messages; surface failures only.
      for (const block of event.message?.content ?? []) {
        if (block.type === "tool_result" && block.is_error) {
          ctx.emit("tool.call", {
            name: "tool_result",
            args: {},
            ok: false,
            output: String(block.content ?? "").slice(0, 2000),
          });
        }
      }
      return;
    }

    if (event.type === "result") {
      if (event.is_error || (event.subtype && event.subtype !== "success")) {
        lastError = String(event.result ?? event.error ?? event.subtype ?? "run failed");
        ctx.emit("agent.message", { text: `Error: ${lastError}` });
      } else if (typeof event.result === "string" && event.result.trim()) {
        lastText = event.result;
      }
      return;
    }

    if (event.type === "error") {
      lastError = String(event.error?.message ?? event.message ?? "unknown error");
      ctx.emit("agent.message", { text: `Error: ${lastError}` });
    }
  };

  const result = await runHarness({ binary, args, cwd: ctx.worktree, env, signal: ctx.signal, onLine, ctx });

  if (result.code !== 0) throw new Error(failMessage(result, "claude", lastError));

  return finalizeRun(ctx, {
    lastText,
    toolCalls,
    fallbackSummary: "Claude Code finished without file changes.",
  });
};

function env_or(value: string | undefined, fallback: string): string {
  return value && value.trim() ? value : fallback;
}
