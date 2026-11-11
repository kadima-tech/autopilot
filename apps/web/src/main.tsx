import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { installClientErrorCapture } from "./lib/clientErrors";
import { installAuthRedirect } from "./lib/auth";
import { installClipboardShortcuts } from "./lib/clipboard";
import { store } from "./lib/store";
import "./styles.css";

// The desktop window has no Edit menu, so clipboard shortcuts need a renderer
// fallback. Installing it before the first render means no early keystroke can
// fall through the crack while React is still mounting.
installClipboardShortcuts();
installClientErrorCapture();
installAuthRedirect();

/**
 * Watch for main-thread stalls.
 *
 * The UI can look alive while clicks do nothing: scrolling is composited, so it
 * keeps working while the main thread is blocked. A frame gap well above one
 * frame is that block. Reporting the longest one in the status bar turns "it
 * froze" into a measurement with a view name attached.
 */
function watchForStalls(): void {
  let last = performance.now();
  let worst = 0;
  const tick = (now: number) => {
    const gap = now - last;
    last = now;
    // Ignore the first frames, tab switches and background throttling.
    if (gap > 1000 && document.visibilityState === "visible") {
      if (gap > worst) {
        worst = gap;
        console.warn(`[perf] main thread stalled ${Math.round(gap)}ms in view "${store.state.view}"`);
        store.set({ uiStall: { ms: Math.round(gap), view: store.state.view, at: Date.now() } });
      }
    }
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}

watchForStalls();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
