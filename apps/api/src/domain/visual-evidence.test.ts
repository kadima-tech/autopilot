import assert from "node:assert/strict";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { pmReportForEvent } from "@autopilot/contracts";
import { configureAttachmentStore } from "./attachments";
import { CommandService } from "./commands";
import { listProjectTaskViews } from "./project-tasks";
import { EventStore } from "./store";
import { openMemoryDb } from "../db/testing";

type Row = Record<string, any>;

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAYAAACp8Z5+AAAAG0lEQVR4nGP49evXfxGNqP8wmgGZA6IZCKoAAM6nLBHwI9C+AAAAAElFTkSuQmCC";
const OTHER_PNG = "iVBORw0KGgoAAAANSUhEUgAAAAUAAAAECAYAAABGM/VAAAAAI0lEQVR4nGOQWxX1/0OUCBiD2CDMAGMgSzAgq4BJMKBrBbEBSnss7eqdzuwAAAAASUVORK5CYII=";
const WIDE_PNG = "iVBORw0KGgoAAAANSUhEUgAAA4QAAASwCAYAAACjAoQOAAAcpElEQVR4nOzXoRHCAAAEwRSBjqYmKqamGKiCeTK3Yv3ZO67r+gAAANBzrAMAAADYMIQAAABRhhAAACDKEAIAAEQZQgAAgChDCAAAEGUIAQAAogwhAABAlCEEAACIMoQAAABRhhAAACDKEAIAAEQZQgAAgChDCAAAEGUIAQAAogwhAABAlCEEAACIMoQAAABRhhAAACDKEAIAAEQZQgAAgChDCAAAEGUIAQAAogwhAABAlCEEAACIMoQAAABRhhAAACDKEAIAAEQZQgAAgChDCAAAEGUIAQAAogwhAABAlCEEAACIMoQAAABRhhAAACDKEAIAAEQZQgAAgChDCAAAEGUIAQAAov5+CB/PFwAAwC2tf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf8oQAgAAjKx/yhACAACMrH/KEAIAAIysf+r2QwgAAMBvGEIAAIAoQwgAABBlCAEAAKIMIQAAQJQhBAAAiDKEAAAAUYYQAAAgyhACAABEGUIAAIAoQwgAABBlCAEAAKIMIQAAQJQhBAAAiDKEAAAAUYYQAAAgyhACAABEGUIAAIAoQwgAABBlCAEAAKIMIQAAQJQhBAAAiDKEAAAAUYYQAAAgyhACAABEGUIAAIAoQwgAABBlCAEAAKIMIQAAQJQhBAAAiDKEAAAAUYYQAAAgyhACAABEGUIAAIAoQwgAABBlCAEAAKIMIQAAQJQhBAAAiDKEAAAAUYYQAAAg6u+H8H2eAAAAt7T+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/ilDCAAAMLL+KUMIAAAwsv4pQwgAADCy/qnbDyEAAAC/YQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEAAAIMoQAgAARBlCAACAKEMIAAAQZQgBAACiDCEAAECUIQQAAIgyhAAAAFGGEIBv+3UsAAAAADDI33og6wgiAGBKCAEAAKaEEAAAYEoIAQAApoQQAABgSggBAACmhBAAAGBKCAEAAKaEEAAAYEoIAQAApoQQAABgSggBAACmhBAAAGBKCAEAAKaEEAAAYEoIAQAApoQQAABgSggBAACmhBAAAGBKCAEAAKaEEAAAYEoIAQAApoQQAABgSggBAACmhBAAAGBKCAEAAKaEEAAAYEoIAQAApoQQAABgSggBAACmhBAAAGBKCAEAAKaEEAAAYEoIAQAApoQQAABgSggBAACmhBAAAGBKCAEAAKaEEAAAYEoIAQAApoQQAABgSggBAACmhBAAAGBKCAEAAKaEEAAAYEoIAQAApoQQAABgKl0qSo1YQSPBAAAAAElFTkSuQmCC";

/**
 * A run in a repository-backed workstream, with a fake repo manager whose diff
 * reports `changedPaths`. Completion is exercised end to end: images published
 * through the run tool, the `run.completed` record, the PM report built from
 * it and the task view that reads it back.
 */
async function fixture(
  t: test.TestContext,
  changedPaths: string[],
  options: { configuration?: Record<string, unknown>; hub?: Record<string, any> } = {},
) {
  configureAttachmentStore(await mkdtemp(path.join(tmpdir(), "autopilot-visual-")));
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug) values ('p1','One','one');
    insert into repos (id, project_id, name, mirror_path) values ('repo_1','p1','web','/tmp/none');
    insert into project_tasks (id, project_id, title, status, sort_order)
      values ('task_1','p1','Restyle checkout','in_progress',0);
    insert into workstreams (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch)
      values ('ws_1','p1','task_1','repo_1','Restyle checkout','Restyle checkout','running','agent/restyle','main');
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
      values ('work_1','ws_1','Restyle checkout','Restyle checkout','low','running',false);
    insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, branch)
      values ('run_1','work_1','ws_1',1,'running','scripted','scripted/deterministic','agent/restyle');
    insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token, status)
      values ('lease_1','run_1','rt',1,now() + interval '1 hour','token_1','active');
  `);
  const repos = {
    mirrorPath: () => "/tmp/none",
    homePath: () => "/tmp/none-home",
    diffStat: async () => ({ files: changedPaths.length, additions: changedPaths.length, deletions: 0 }),
    diffNames: async () => changedPaths,
    mergeFastForward: async () => undefined,
  };
  if (options.configuration) {
    await db.rows(`update projects set configuration = $1::jsonb where id = 'p1'`, [JSON.stringify(options.configuration)]);
  }
  const store = new EventStore(db);
  const commands = new CommandService(db, store, repos as any, {} as any);
  if (options.hub) commands.attachHub(options.hub as any);
  const publish = (data: string, caption: string) =>
    commands.attachImage({ token: "token_1", name: `${caption}.png`, mimeType: "image/png", data, caption });
  const complete = async () => {
    await commands.completeRun("run_1", "completed", "Restyled the checkout.", undefined);
    const row = (await db.one<Row>(
      `select seq, payload, created_at from events where run_id = 'run_1' and type = 'run.completed'`,
    ))!;
    const payload = typeof row.payload === "string" ? JSON.parse(row.payload) : row.payload;
    const report = pmReportForEvent(
      { seq: Number(row.seq), type: "run.completed", payload, createdAt: new Date().toISOString() },
      { workstreamId: "ws_1", workstreamTitle: "Restyle checkout", projectTaskId: "task_1" },
    )!;
    const [task] = await listProjectTaskViews(db, ["p1"]);
    return { payload, report, workstream: task!.workstreams[0]! };
  };
  return { db, commands, publish, complete };
}

test("a visual change ends with its screenshot on the report and the task", async (t) => {
  const f = await fixture(t, ["src/components/Checkout.tsx", "src/api/cart.ts"]);
  assert.equal((await f.publish(PNG, "After")).ok, true);

  const { payload, report, workstream } = await f.complete();
  assert.equal(payload.images.length, 1);
  assert.equal(payload.visualEvidence.status, "attached");
  assert.deepEqual(payload.visualEvidence.visualPaths, ["src/components/Checkout.tsx"]);

  assert.deepEqual(report.images.map((image) => image.caption), ["After"]);
  assert.match(report.text, /Visual change: 1 screenshot of the result attached\./);
  assert.equal(report.runId, "run_1");

  assert.deepEqual(workstream.resultImages.map((image) => image.id), [payload.images[0].id]);
  assert.equal(workstream.resultVisualEvidence?.status, "attached");
});

test("the same image published twice in one run is attached once", async (t) => {
  const f = await fixture(t, ["src/styles/app.css"]);
  const first = await f.publish(PNG, "After");
  const again = await f.publish(PNG, "After again");
  const other = await f.publish(OTHER_PNG, "Mobile");
  assert.equal(first.ok && again.ok && other.ok, true);
  assert.equal((again as any).result.duplicate, true);
  assert.equal((again as any).result.url, (first as any).result.url);

  const { payload } = await f.complete();
  assert.deepEqual(payload.images.map((image: Row) => image.caption), ["After", "Mobile"]);
  const stored = await f.db.one<Row>(`select count(*)::int as n from attachments where run_id = 'run_1'`);
  assert.equal(stored?.n, 2);
});

test("a visual change without a screenshot reports the evidence as missing, with the reason, and still completes", async (t) => {
  const f = await fixture(t, ["src/pages/checkout.vue"]);
  const reported = await f.commands.reportImageUnavailable({ token: "token_1", reason: "The app needs a database that is not available here." });
  assert.equal(reported.ok, true);

  const { payload, report, workstream } = await f.complete();
  assert.deepEqual(payload.images, []);
  assert.equal(payload.visualEvidence.status, "missing");
  assert.equal(payload.visualEvidence.captureNote, "The app needs a database that is not available here.");
  assert.match(report.text, /Visual evidence missing: .*\(The app needs a database that is not available here\)\./);
  assert.deepEqual(report.images, []);
  assert.equal(report.kind, "completed");
  assert.equal(workstream.resultVisualEvidence?.status, "missing");
  const run = await f.db.one<Row>(`select status from runs where id = 'run_1'`);
  assert.equal(run?.status, "completed");
});

test("a missing-screenshot report needs a reason and a live run", async (t) => {
  const f = await fixture(t, ["src/App.tsx"]);
  assert.equal((await f.commands.reportImageUnavailable({ token: "token_1", reason: "  " })).ok, false);
  assert.equal((await f.commands.reportImageUnavailable({ token: "wrong", reason: "x" })).ok, false);
});

test("a visual change whose agent said nothing is still reported as missing evidence", async (t) => {
  const f = await fixture(t, ["src/App.tsx"]);
  const { payload, report } = await f.complete();
  assert.equal(payload.visualEvidence.status, "missing");
  assert.match(payload.visualEvidence.captureNote, /no capture command/);
  assert.match(report.text, /no screenshot was captured/);
});

test("a non-visual change attaches nothing and says it was not visual", async (t) => {
  const f = await fixture(t, ["apps/api/src/server.ts", "README.md"]);
  const { payload, report, workstream } = await f.complete();
  assert.deepEqual(payload.images, []);
  assert.equal(payload.visualEvidence.status, "not_visual");
  assert.equal(payload.visualEvidence.visual, false);
  assert.match(report.text, /Not a visual change, so no screenshot was expected\./);
  assert.deepEqual(report.images, []);
  assert.deepEqual(workstream.resultImages, []);
});

test("a run that changed nothing attaches nothing, even if it published an image", async (t) => {
  const f = await fixture(t, []);
  assert.equal((await f.publish(PNG, "Stale")).ok, true);
  const { payload, report, workstream } = await f.complete();
  assert.deepEqual(payload.images, []);
  assert.equal(payload.visualEvidence.status, "no_changes");
  assert.equal(report.terse, true);
  assert.deepEqual(report.images, []);
  assert.deepEqual(workstream.resultImages, []);
});

function captureHub(
  respond: (input: { action: string; command: string; route?: string }) => {
    ok: boolean;
    detail?: string;
    output?: string;
    screenshot?: { name: string; mimeType: string; data: string };
  },
) {
  const calls: Array<{ action: string; command: string; route?: string }> = [];
  return {
    calls,
    hub: {
      execInWorkspace: async (input: { action: string; command: string; route?: string }) => {
        calls.push(input);
        return respond(input);
      },
      cancelRun() {},
      installSandbox: async () => ({ ok: true, detail: "" }),
      refreshModels: async () => ({ ok: true, detail: "" }),
      installHarness: async () => ({ ok: true, detail: "" }),
      pushVault: async () => undefined,
      releaseWorkspaces() {},
      wake() {},
    },
  };
}

test("a visual run with no agent screenshot captures one as a step of the run", async (t) => {
  const capture = captureHub(() => ({
    ok: true,
    detail: "Finished successfully.",
    screenshot: { name: "after.png", mimeType: "image/png", data: WIDE_PNG },
  }));
  const f = await fixture(t, ["src/components/Checkout.tsx"], {
    hub: capture.hub,
    configuration: {
      playbook: {
        capture: "capture {out} --screen {route}",
        captureSurface: "Checkout",
        captureRoute: "/checkout",
      },
    },
  });

  const { payload, report, workstream } = await f.complete();
  assert.equal(payload.images.length, 1);
  assert.equal(payload.images[0].caption, "Checkout · 900×1200 · project capture command");
  assert.equal(payload.visualEvidence.status, "attached");
  assert.equal(report.images.length, 1);
  assert.equal(workstream.resultImages.length, 1);
  assert.deepEqual(
    capture.calls.map(({ action, command, route }) => ({ action, command, route })),
    [{ action: "capture", command: "capture {out} --screen {route}", route: "/checkout" }],
  );
  const image = await f.db.one<Row>(`select payload from events where run_id = 'run_1' and type = 'agent.image'`);
  const event = typeof image?.payload === "string" ? JSON.parse(image.payload) : image?.payload;
  assert.equal(event.source, "run");
});

test("the fixture/render fallback is used when the real window cannot repaint", async (t) => {
  const capture = captureHub((input) =>
    input.command.startsWith("window")
      ? { ok: false, detail: "Could not start native: no display in the sandbox." }
      : { ok: true, detail: "Finished successfully.", screenshot: { name: "fixture.png", mimeType: "image/png", data: OTHER_PNG } },
  );
  const f = await fixture(t, ["apps/native/chat/src/widgets/images.rs"], {
    hub: capture.hub,
    configuration: {
      playbook: {
        capture: "window {out}",
        captureFallback: "fixture {out}",
        captureSurface: "Workstream activity",
      },
    },
  });

  const { payload } = await f.complete();
  assert.equal(payload.visualEvidence.status, "attached");
  assert.equal(payload.images[0].caption, "Workstream activity · 5×4 · fixture/render fallback");
  assert.deepEqual(capture.calls.map((call) => call.command), ["window {out}", "fixture {out}"]);
  assert.match(capture.calls[0]!.command, /^window/);
});

test("a blank capture is refused and the real failure is recorded", async (t) => {
  const blank = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAYAAACp8Z5+AAAAD0lEQVR4nGP4jwYYSBcAAHg8P8FY7imoAAAAAElFTkSuQmCC";
  const capture = captureHub(() => ({
    ok: true,
    detail: "Finished successfully.",
    screenshot: { name: "locked.png", mimeType: "image/png", data: blank },
  }));
  const f = await fixture(t, ["src/pages/checkout.vue"], {
    hub: capture.hub,
    configuration: {
      playbook: { capture: "window {out}", captureFallback: "fixture {out}", captureSurface: "Checkout" },
    },
  });

  const { payload, report, workstream } = await f.complete();
  assert.deepEqual(payload.images, []);
  assert.equal(payload.visualEvidence.status, "missing");
  assert.match(payload.visualEvidence.captureNote, /blank/);
  assert.match(payload.visualEvidence.captureNote, /fixture\/render fallback/);
  assert.match(report.text, /Visual evidence missing/);
  assert.equal(workstream.resultVisualEvidence?.status, "missing");
  assert.equal(capture.calls.length, 2);
});

test("a blank image is refused at the shipped publish path", async (t) => {
  const f = await fixture(t, ["src/components/Checkout.tsx"]);
  const blank = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAYAAACp8Z5+AAAAD0lEQVR4nGP4jwYYSBcAAHg8P8FY7imoAAAAAElFTkSuQmCC";
  const published = await f.publish(blank, "Locked screen");
  assert.equal(published.ok, false);
  assert.match(published.error ?? "", /blank|flat colour/);
  const stored = await f.db.one<Row>(`select count(*)::int as n from attachments where run_id = 'run_1'`);
  assert.equal(stored?.n, 0);
});

test("a visual run with no capture command records why instead of claiming it is not visual", async (t) => {
  const capture = captureHub(() => ({ ok: true, detail: "" }));
  const f = await fixture(t, ["src/styles/app.css"], { hub: capture.hub });
  const { payload, report } = await f.complete();
  assert.equal(payload.visualEvidence.status, "missing");
  assert.match(payload.visualEvidence.captureNote, /no capture command/);
  assert.match(payload.visualEvidence.captureNote, /No fixture\/render fallback/);
  assert.match(report.text, /Visual evidence missing/);
  assert.equal(capture.calls.length, 0);
});

test("a capture step that throws still completes the run and records missing evidence", async (t) => {
  const f = await fixture(t, ["src/components/Checkout.tsx"], {
    hub: {
      execInWorkspace: async () => {
        throw new Error("the runtime dropped the request");
      },
      cancelRun() {},
      installSandbox: async () => ({ ok: true, detail: "" }),
      refreshModels: async () => ({ ok: true, detail: "" }),
      installHarness: async () => ({ ok: true, detail: "" }),
      pushVault: async () => undefined,
      releaseWorkspaces() {},
      wake() {},
    },
    configuration: { playbook: { capture: "capture {out}" } },
  });
  const { payload, report } = await f.complete();
  assert.equal(payload.visualEvidence.status, "missing");
  assert.match(payload.visualEvidence.captureNote, /capture step failed|runtime dropped/);
  assert.equal(report.kind, "completed");
  const run = await f.db.one<Row>(`select status from runs where id = 'run_1'`);
  assert.equal(run?.status, "completed");
});

test("a non-visual run does not invoke capture", async (t) => {
  const capture = captureHub(() => ({ ok: true, detail: "" }));
  const f = await fixture(t, ["apps/api/src/server.ts", "README.md"], { hub: capture.hub });
  const { payload } = await f.complete();
  assert.equal(payload.visualEvidence.status, "not_visual");
  assert.equal(capture.calls.length, 0);
});

test("a screenshot the agent already published is not captured twice", async (t) => {
  const capture = captureHub(() => ({
    ok: true,
    detail: "Finished successfully.",
    screenshot: { name: "after.png", mimeType: "image/png", data: PNG },
  }));
  const f = await fixture(t, ["src/components/Checkout.tsx"], {
    hub: capture.hub,
    configuration: { playbook: { capture: "capture {out}" } },
  });
  assert.equal((await f.publish(PNG, "After")).ok, true);
  const { payload } = await f.complete();
  assert.equal(payload.images.length, 1);
  assert.equal(capture.calls.length, 0);
});
