import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { installClipboardShortcuts } from "./lib/clipboard";
import "./styles.css";

// The desktop window has no Edit menu, so clipboard shortcuts need a renderer
// fallback. Installing it before the first render means no early keystroke can
// fall through the crack while React is still mounting.
installClipboardShortcuts();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
