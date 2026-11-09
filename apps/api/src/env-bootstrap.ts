import { loadProjectEnv } from "./env";

/**
 * Side-effect entry point for the API process.
 *
 * It is imported before the rest of the server modules so a `.env` value is in
 * `process.env` even for modules that snapshot the environment at import time.
 */
loadProjectEnv();
