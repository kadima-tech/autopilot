export interface FetchJsonResult {
  status: number;
  body: unknown;
  retryAfter: string | null;
  error: string | null;
}

export interface FetchJsonOptions {
  timeoutMs: number;
  /** Report network failures generically; their messages can echo request details. */
  sanitizeNetworkErrors?: boolean;
}

/** GET a JSON endpoint. Never throws: failures come back in `error`, with status 0 when no response arrived. */
export async function fetchJson(
  url: string,
  headers: Record<string, string>,
  options: FetchJsonOptions,
): Promise<FetchJsonResult> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), options.timeoutMs);
  try {
    const response = await fetch(url, { headers, signal: controller.signal });
    const raw = await response.text();
    let body: unknown = null;
    try {
      body = raw ? (JSON.parse(raw) as unknown) : null;
    } catch {
      body = null;
    }
    if (!response.ok) {
      return {
        status: response.status,
        body,
        retryAfter: response.headers.get("retry-after"),
        error: `HTTP ${response.status}`,
      };
    }
    return { status: response.status, body, retryAfter: null, error: null };
  } catch (err) {
    const aborted = err instanceof Error && err.name === "AbortError";
    let error: string;
    if (aborted) error = `request timed out after ${options.timeoutMs}ms`;
    else if (options.sanitizeNetworkErrors) error = "network request failed";
    else error = err instanceof Error ? err.message : String(err);
    return { status: 0, body: null, retryAfter: null, error };
  } finally {
    clearTimeout(timer);
  }
}
