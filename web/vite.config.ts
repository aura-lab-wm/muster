/// <reference types="vitest" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Relative base: the Rust server serves web/dist at "/" and the desktop shell loads it from there.
// assetsInlineLimit 0: the server CSP is `font-src 'self'`, so nothing may be inlined as a data: URI.
export default defineConfig({
  base: "./",
  plugins: [react()],
  build: { outDir: "dist", assetsInlineLimit: 0, sourcemap: false },
  server: {
    host: "127.0.0.1",
    port: 3181,
    proxy: {
      "/api": "http://127.0.0.1:3180",
      "/ws": { target: "ws://127.0.0.1:3180", ws: true },
    },
  },
  test: { environment: "node", include: ["src/**/*.test.{ts,tsx}"] },
});
