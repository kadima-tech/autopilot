/**
 * Send the browser to the control plane's sign-in page when a request is
 * refused for a missing or expired session. Only the operator-auth refusal
 * carries the marker header; a 401 from a run-scoped tool token does not.
 */
export function installAuthRedirect(win: Window = window): void {
  const nativeFetch = win.fetch.bind(win);
  let redirecting = false;
  win.fetch = async (input, init) => {
    const response = await nativeFetch(input, init);
    if (response.status === 401 && response.headers.get("x-autopilot-auth") === "required" && !redirecting) {
      redirecting = true;
      const next = `${win.location.pathname}${win.location.search}${win.location.hash}`;
      win.location.assign(`/login?next=${encodeURIComponent(next)}`);
    }
    return response;
  };
}
