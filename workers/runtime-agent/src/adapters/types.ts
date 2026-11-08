export interface AdapterContext {
  worktree: string;
  /** Imported harness configuration to apply, if the task selected one. */
  profile: {
    configDirEnv: string | null;
    subdir: string | null;
    files: Record<string, string>;
    settings: Record<string, unknown>;
  } | null;
  branch: string;
  model: string;
  task: { title: string; objective: string; risk: string };
  emit: (type: string, payload: Record<string, unknown>) => void;
  signal: AbortSignal;
  log: (msg: string) => void;
}

export interface AdapterResult {
  summary: string;
}

export type Adapter = (ctx: AdapterContext) => Promise<AdapterResult>;
