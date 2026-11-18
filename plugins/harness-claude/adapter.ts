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
import { CLAUDE_BASE_SETTINGS, claudeRunSettings } from "./approvals";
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
import {
  editFromHunks,
  editFromStrings,
  ToolCalls,
  worktreePath,
  type PatchHunk,
  type ToolCallResult,
} from "../../workers/runtime-agent/src/adapters/tool-calls";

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
  // Headless Claude denies any command outside its allowlist.
  const runSettings =
    permissionMode === "bypassPermissions" ? CLAUDE_BASE_SETTINGS : claudeRunSettings(ctx);
  const settingsFile = path.join(home, "autopilot-approvals.json");
  await writeFile(settingsFile, JSON.stringify(runSettings), "utf8");
  args.push("--settings", settingsFile);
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

  let stream = claudeStream(ctx, permissionMode);
  let result = await runHarness({ binary, args, cwd: ctx.worktree, env, signal: ctx.signal, onLine: stream.onLine, ctx });
  if (stream.resumeMissing && !result.aborted) {
    ctx.emit("run.progress", { message: "The earlier Claude session is not on this computer; starting a new one." });
    const fresh = { ...ctx, resumeSessionId: null };
    const resumeAt = args.indexOf("--resume");
    stream = claudeStream(fresh, permissionMode);
    result = await runHarness({
      binary,
      args: [...args.slice(0, resumeAt), ...args.slice(resumeAt + 2)],
      cwd: ctx.worktree,
      env,
      signal: ctx.signal,
      onLine: stream.onLine,
      ctx: fresh,
    });
  }

  if (result.code !== 0) throw new Error(failMessage(result, "claude", stream.lastError));

  return finalizeRun(ctx, {
    lastText: stream.lastText,
    toolCalls: stream.tools.count,
    fallbackSummary: "Claude Code finished without file changes.",
  });
};

/** Claude's Bash tool reports a non-zero exit as an error result that starts with the code. */
const EXIT_CODE = /^Exit code (\d+)/;

function eventTime(event: any): number | undefined {
  const at = Date.parse(String(event.timestamp ?? ""));
  return Number.isFinite(at) ? at : undefined;
}

/**
 * What a tool result adds beyond its text. `structured` is the tool's own
 * result object, which Claude sends beside the content block.
 */
function claudeToolResult(
  call: { name: string; args: Record<string, unknown> } | undefined,
  block: any,
  structured: any,
  worktree: string,
): ToolCallResult {
  const failed = Boolean(block.is_error);
  const result: ToolCallResult = { ok: !failed, output: block.content };
  if (!call) return result;
  const detail = structured && typeof structured === "object" ? structured : {};
  const file = worktreePath(worktree, String(detail.filePath ?? call.args.file_path ?? ""));

  if (call.name === "Bash") {
    const reported = failed ? EXIT_CODE.exec(String(typeof block.content === "string" ? block.content : ""))?.[1] : undefined;
    if (reported) result.exitCode = Number(reported);
    // A foreground command that did not fail exited 0; a background one has not exited yet.
    else if (!failed && !call.args.run_in_background) result.exitCode = 0;
  }
  if (call.name === "Read" && typeof detail.file?.startLine === "number" && typeof detail.file?.numLines === "number") {
    result.range = { start: detail.file.startLine, end: detail.file.startLine + Math.max(1, detail.file.numLines) - 1 };
  }
  if (failed || !file) return result;
  const hunks: PatchHunk[] = Array.isArray(detail.structuredPatch) ? detail.structuredPatch : [];
  if (hunks.length > 0) result.edit = editFromHunks(file, hunks);
  else if (detail.type === "create" && typeof detail.content === "string") result.edit = editFromStrings(file, "", detail.content);
  else if (typeof call.args.old_string === "string" && typeof call.args.new_string === "string") {
    result.edit = editFromStrings(file, call.args.old_string, call.args.new_string);
  }
  return result;
}

/** Maps Claude's stream-json lines to events; `runClaude` reads what it gathered. */
export function claudeStream(ctx: Pick<AdapterContext, "emit" | "resumeSessionId" | "worktree">, permissionMode: string, now?: () => number) {
  const tools = new ToolCalls(ctx.emit, now);
  const stream = { lastText: "", lastError: "", resumeMissing: false, tools, onLine };
  let started = false;

  function onLine(line: string) {
    let event: any;
    try {
      event = JSON.parse(line);
    } catch {
      return;
    }

    // Claude ends at once, with no session and no turn, when the session to
    // resume is not in this config directory (it ran on another computer).
    if (event.type === "result" && ctx.resumeSessionId && !started && event.is_error && Number(event.num_turns ?? 0) === 0) {
      stream.resumeMissing = true;
      return;
    }

    if (event.type === "system" && event.subtype === "init") {
      started = true;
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
          stream.lastText = String(block.text);
          ctx.emit("agent.message", { text: stream.lastText });
        } else if (block.type === "tool_use") {
          tools.started(
            { callId: block.id ? String(block.id) : undefined, name: String(block.name ?? "tool"), args: block.input },
            eventTime(event),
          );
        }
      }
      return;
    }

    if (event.type === "user") {
      const content = Array.isArray(event.message?.content) ? event.message.content : [];
      const results = content.filter((block: any) => block?.type === "tool_result");
      // The structured result describes the message's one tool result.
      const structured = results.length === 1 ? (event.tool_use_result ?? event.toolUseResult) : undefined;
      for (const block of results) {
        const callId = block.tool_use_id ? String(block.tool_use_id) : undefined;
        tools.completed({ callId }, claudeToolResult(tools.pending(callId), block, structured, ctx.worktree), eventTime(event));
      }
      return;
    }

    if (event.type === "result") {
      if (event.is_error || (event.subtype && event.subtype !== "success")) {
        stream.lastError = String(event.result ?? event.error ?? event.subtype ?? "run failed");
        ctx.emit("agent.message", { text: `Error: ${stream.lastError}` });
      } else if (typeof event.result === "string" && event.result.trim()) {
        stream.lastText = event.result;
      }
      return;
    }

    if (event.type === "error") {
      stream.lastError = String(event.error?.message ?? event.message ?? "unknown error");
      ctx.emit("agent.message", { text: `Error: ${stream.lastError}` });
    }
  }

  return stream;
}

function env_or(value: string | undefined, fallback: string): string {
  return value && value.trim() ? value : fallback;
}
