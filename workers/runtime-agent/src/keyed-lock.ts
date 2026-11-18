const tails = new Map<string, Promise<void>>();

/**
 * Run `task` once every earlier task for `key` in this process has settled,
 * whether it succeeded or failed. Tasks for different keys run side by side.
 * `onWait` is called when the task has to queue behind another.
 */
export async function withKeyedLock<T>(key: string, task: () => Promise<T>, onWait?: () => void): Promise<T> {
  const previous = tails.get(key);
  let release!: () => void;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  const tail = (previous ?? Promise.resolve()).then(() => held);
  tails.set(key, tail);
  if (previous) {
    onWait?.();
    await previous;
  }
  try {
    return await task();
  } finally {
    release();
    if (tails.get(key) === tail) tails.delete(key);
  }
}
