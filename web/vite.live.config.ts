/// Dev-only: Vite with hot reload in front of a REAL `aura web` on 127.0.0.1:3108 (real data), for UI work.
/// The server pins Host and Origin to its own address, so the proxy presents itself as that origin.
/// Open http://127.0.0.1:3108/?t=<token> once in the same browser profile first (sets the session cookie,
/// which the browser also sends to :3181 because cookies are per host, not per port).
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const AURA = "127.0.0.1:3108";
const asAura = (proxy: { on: (ev: string, f: (req: { setHeader: (k: string, v: string) => void }) => void) => void }) => {
  proxy.on("proxyReq", (req) => req.setHeader("origin", `http://${AURA}`));
  proxy.on("proxyReqWs", (req) => req.setHeader("origin", `http://${AURA}`));
};

export default defineConfig({
  base: "./",
  plugins: [react()],
  server: {
    host: "127.0.0.1",
    port: 3181,
    strictPort: true,
    proxy: {
      "/api": { target: `http://${AURA}`, changeOrigin: true, configure: asAura },
      "/ws": { target: `ws://${AURA}`, ws: true, changeOrigin: true, configure: asAura },
    },
  },
});
