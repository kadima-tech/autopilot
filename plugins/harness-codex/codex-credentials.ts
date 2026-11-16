import path from "node:path";
import { jwtPayload, readJsonFile, recordOf, text } from "../../workers/runtime-agent/src/util/json";

export interface CodexAuth {
  accessToken: string | null;
  accountId: string | null;
  apiKey: string | null;
  /** Email or username from the stored ID token, for labelling the account. */
  account: string | null;
}

export interface ReadCodexAuthOptions {
  readJson?: (file: string) => Promise<unknown>;
  /** Fall back to the process's OPENAI_API_KEY when auth.json has none. */
  envApiKeyFallback?: boolean;
}

/** The sign-in stored in `<dir>/auth.json`. */
export async function readCodexAuth(dir: string, options: ReadCodexAuthOptions = {}): Promise<CodexAuth> {
  const readJson = options.readJson ?? readJsonFile;
  const root = recordOf(await readJson(path.join(dir, "auth.json")));
  const tokens = recordOf(root?.tokens);
  const idToken = text(tokens?.id_token);
  const claims = idToken ? jwtPayload(idToken) : null;
  const profile = recordOf(claims?.["https://api.openai.com/profile"]);
  return {
    accessToken: text(tokens?.access_token),
    accountId: text(tokens?.account_id),
    apiKey:
      text(root?.OPENAI_API_KEY) ?? (options.envApiKeyFallback ? text(process.env.OPENAI_API_KEY) : null),
    account: text(claims?.email) ?? text(claims?.preferred_username) ?? text(profile?.email) ?? null,
  };
}
