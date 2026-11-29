/// Dev-only: Vite with hot reload in front of a REAL `muster web` on 127.0.0.1:3108 (real data), for UI work.
/// The server pins Host and Origin to its own address, so the proxy presents itself as that origin, but ONLY
/// for requests that really come from this dev page: Host must be 127.0.0.1:3181 and Origin (when sent) must
/// be http://127.0.0.1:3181. Anything else (another local port, a LAN address) is refused before it reaches
/// muster web, so the proxy cannot be used to ride the session cookie. Bound to loopback, strict port.
/// Open http://127.0.0.1:3108/?t=<token> once in the same browser profile first (sets the session cookie,
/// which the browser also sends to :3181 because cookies are per host, not per port).
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import type { IncomingMessage, ServerResponse } from "node:http";
import type { Socket } from "node:net";

const Muster = "127.0.0.1:3108";
const SELF = "127.0.0.1:3181";

/** True when a request comes from this dev page itself. */
export function fromSelf(headers: IncomingMessage["headers"]): boolean {
  const origin = headers.origin;
  return headers.host === SELF && (origin === undefined || origin === `http://${SELF}`);
}

interface ProxyLike {
  on(ev: "proxyReq", f: (proxyReq: { setHeader(k: string, v: string): void; destroy(): void }, req: IncomingMessage, res: ServerResponse) => void): void;
  on(ev: "proxyReqWs", f: (proxyReq: { setHeader(k: string, v: string): void; destroy(): void }, req: IncomingMessage, socket: Socket) => void): void;
}

const asMuster = (proxy: ProxyLike) => {
  proxy.on("proxyReq", (proxyReq, req, res) => {
    if (!fromSelf(req.headers)) {
      proxyReq.destroy();
      res.writeHead(403, { "content-type": "text/plain" }).end("refused: not from the dev page");
      return;
    }
    proxyReq.setHeader("origin", `http://${Muster}`);
  });
  proxy.on("proxyReqWs", (proxyReq, req, socket) => {
    if (!fromSelf(req.headers)) {
      proxyReq.destroy();
      socket.destroy();
      return;
    }
    proxyReq.setHeader("origin", `http://${Muster}`);
  });
};

export default defineConfig({
  base: "./",
  plugins: [react()],
  server: {
    host: "127.0.0.1",
    port: 3181,
    strictPort: true,
    proxy: {
      "/api": { target: `http://${Muster}`, changeOrigin: true, configure: (p) => asMuster(p as unknown as ProxyLike) },
      "/ws": { target: `ws://${Muster}`, ws: true, changeOrigin: true, configure: (p) => asMuster(p as unknown as ProxyLike) },
    },
  },
});
