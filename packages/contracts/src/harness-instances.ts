import {
  projectAllowsHarness,
  projectHarnessAccount,
  type HarnessUsage,
  type HarnessView,
  type ProjectHarnessPolicy,
} from "./index";

/**
 * One account a task can run on: a ready harness plus the imported config
 * (profile) it reads, or the machine's ambient config when `profileId` is null.
 */
export interface HarnessInstanceOption {
  /** Stable select value: `adapter` or `adapter:profileId`. */
  key: string;
  adapter: string;
  profileId: string | null;
  harnessName: string;
  version: string | null;
  /** The signed-in account or the config's name. */
  account: string;
  usage: HarnessUsage | null;
  /** The project assigns this account to the harness. */
  projectAccount: boolean;
}

export function harnessInstanceKey(adapter: string, profileId: string | null): string {
  return profileId ? `${adapter}:${profileId}` : adapter;
}

/** "Claude Code · sjaak@kadima.tech". */
export function harnessInstanceLabel(option: HarnessInstanceOption): string {
  return `${option.harnessName} · ${option.account}`;
}

/**
 * The accounts a project's task may run on, harness by harness in the
 * harnesses' order: imported configs (the project's assigned one first), then
 * the ambient config. A harness the project pins an account for has no ambient
 * option, since the server would apply the pinned account anyway. Harnesses
 * that are not ready or that the project does not allow are left out.
 */
export function harnessInstanceOptions(
  harnesses: HarnessView[],
  policy: ProjectHarnessPolicy,
): HarnessInstanceOption[] {
  const options: HarnessInstanceOption[] = [];
  for (const harness of harnesses) {
    const adapter = harness.adapter?.trim();
    if (!adapter || harness.status !== "ready" || !projectAllowsHarness(policy, adapter)) continue;
    const pinned = projectHarnessAccount(policy, adapter);
    const instances = harness.instances ?? [];
    const base = { adapter, harnessName: harness.name, version: harness.version ?? null };

    const imported = (harness.profiles ?? []).map((profile) => {
      const instance = instances.find((row) => row.profileId === profile.id);
      return {
        ...base,
        key: harnessInstanceKey(adapter, profile.id),
        profileId: profile.id,
        account: instance?.account?.trim() || profile.name,
        usage: instance?.usage ?? null,
        projectAccount: profile.id === pinned,
      };
    });
    imported.sort((a, b) => Number(b.projectAccount) - Number(a.projectAccount));
    options.push(...imported);

    if (!pinned) {
      const ambient = instances.find((row) => !row.configPath && !row.profileId);
      options.push({
        ...base,
        key: harnessInstanceKey(adapter, null),
        profileId: null,
        account: ambient?.account?.trim() || "ambient config",
        usage: ambient?.usage ?? null,
        projectAccount: false,
      });
    }
  }
  return options;
}
