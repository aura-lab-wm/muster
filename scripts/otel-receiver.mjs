// A minimal OTLP/HTTP-JSON logs receiver for scripts/otel-cache-check.mjs.
// Binds 127.0.0.1 only, accepts POST /v1/logs, appends each body as one line to a file.
// Standalone: node scripts/otel-receiver.mjs <port> <out.jsonl>
import http from "node:http";
import fs from "node:fs";
import { fileURLToPath } from "node:url";

const MAX_BODY = 16 << 20;

export function startReceiver(port, file) {
  const server = http.createServer((req, res) => {
    if (req.method !== "POST" || req.url !== "/v1/logs") {
      res.writeHead(404).end();
      return;
    }
    const chunks = [];
    let n = 0;
    req.on("data", (c) => {
      n += c.length;
      if (n > MAX_BODY) req.destroy();
      else chunks.push(c);
    });
    req.on("end", () => {
      fs.appendFileSync(file, Buffer.concat(chunks).toString("utf8").replace(/\n/g, " ") + "\n");
      res.writeHead(200, { "content-type": "application/json" }).end("{}");
    });
  });
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, "127.0.0.1", () => resolve(server));
  });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [port, file] = process.argv.slice(2);
  if (!port || !file) throw new Error("usage: otel-receiver.mjs <port> <out.jsonl>");
  await startReceiver(Number(port), file);
  console.log(`listening on 127.0.0.1:${port}`);
}
