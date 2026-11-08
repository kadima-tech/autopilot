import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// Ports and API target are configurable so a second instance (preview) can run
// beside the main one without editing source.
const port = Number(process.env.WEB_PORT ?? 5180);
const apiTarget = process.env.API_TARGET ?? "http://127.0.0.1:3001";

export default defineConfig({
  plugins: [react()],
  server: {
    port,
    strictPort: true,
    proxy: {
      "/api": {
        target: apiTarget,
        changeOrigin: true,
        ws: true,
      },
    },
  },
});
