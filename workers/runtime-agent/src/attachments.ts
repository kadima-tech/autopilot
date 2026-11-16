import { execFile } from "node:child_process";
import { appendFile, mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { AttachmentData } from "@autopilot/contracts";

const run = promisify(execFile);

const ATTACHMENT_DIR = ".autopilot/attachments";
const IGNORE_PATTERN = ".autopilot/";

export interface MaterialisedAttachment {
  id: string;
  name: string;
  path: string;
}

export interface MaterialisedAttachments {
  files: MaterialisedAttachment[];
  /** Prompt section to append to the task objective. */
  objective: string;
}

const MIME_EXTENSION: Record<string, string> = {
  "image/png": ".png",
  "image/jpeg": ".jpg",
  "image/jpg": ".jpg",
  "image/gif": ".gif",
  "image/webp": ".webp",
  "image/avif": ".avif",
};

function safeFilename(name: string, mimeType: string, index: number): string {
  const extension = path.extname(name).toLowerCase();
  const base = path
    .basename(name, extension)
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 60);
  const suffix =
    MIME_EXTENSION[mimeType.toLowerCase()] ?? (/^\.[a-z0-9]+$/.test(extension) ? extension : ".png");
  return `${String(index + 1).padStart(2, "0")}-${base || "image"}${suffix}`;
}

/**
 * Keep materialised images out of the platform-owned commit.
 *
 * The harness sees the files in its worktree (so its sandbox permits reading
 * them), but they are platform input, not changes the agent made. Adding the
 * pattern to the repository's local exclude is enough for both `git add -A`
 * and any harness that runs its own commit.
 */
async function ignoreAttachmentDir(worktree: string): Promise<void> {
  try {
    // `info/exclude` is shared by every worktree of the mirror, so resolve it
    // from the common git dir rather than the per-worktree one.
    const { stdout } = await run("git", ["rev-parse", "--git-common-dir"], { cwd: worktree });
    const common = stdout.trim();
    if (!common) return;
    const commonDir = path.isAbsolute(common) ? common : path.resolve(worktree, common);
    const excludePath = path.join(commonDir, "info", "exclude");
    let existing = "";
    try {
      existing = await readFile(excludePath, "utf8");
    } catch {
      /* the file is created below */
    }
    const lines = existing.split(/\r?\n/).map((line) => line.trim());
    if (lines.includes(IGNORE_PATTERN)) return;
    await mkdir(path.dirname(excludePath), { recursive: true });
    await appendFile(excludePath, `${existing && !existing.endsWith("\n") ? "\n" : ""}${IGNORE_PATTERN}\n`, "utf8");
  } catch {
    /* An unwritable exclude file is not fatal: finalize pathspecs exclude it too. */
  }
}

/**
 * Write lease attachments into the run's worktree.
 *
 * Everything the harness needs travels with the lease; the worker does not call
 * back to the control plane. Images go under `.autopilot/attachments`, which is
 * excluded from the commit, and the prompt points at the absolute paths so a
 * vision-capable harness can open them with its normal file tool.
 */
export async function prepareAttachments(
  worktree: string,
  attachments: AttachmentData[] | undefined,
): Promise<MaterialisedAttachments> {
  if (!attachments?.length) return { files: [], objective: "" };

  const dir = path.join(worktree, ATTACHMENT_DIR);
  await mkdir(dir, { recursive: true });
  await ignoreAttachmentDir(worktree);

  const files: MaterialisedAttachment[] = [];
  for (const [index, attachment] of attachments.entries()) {
    const filename = safeFilename(attachment.name, attachment.mimeType, index);
    const target = path.join(dir, filename);
    await writeFile(target, Buffer.from(String(attachment.data ?? ""), "base64"));
    files.push({ id: attachment.id, name: attachment.name, path: target });
  }

  const objective = [
    "## Attached images",
    "",
    "These images belong to this work: attached by the user (to this message or an earlier one in the conversation) or taken from the ticket it came from, such as a bug report's screenshot. Open them with your file-reading tool when the task depends on what they show:",
    ...files.map((file) => `- \`${file.path}\` (${file.name.replace(/[\r\n]+/g, " ").slice(0, 200)})`),
  ].join("\n");

  return { files, objective };
}
