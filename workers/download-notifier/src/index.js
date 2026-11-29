import { EmailMessage } from "cloudflare:email";

const STATE_KEY = "release_asset_counts_v1";
const MAX_BODY_BYTES = 128 * 1024;
const MAX_RELEASES = 25;
const MAX_ASSETS_PER_RELEASE = 30;

function json(data, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
      "X-Content-Type-Options": "nosniff",
    },
  });
}

/** Constant-time string comparison via SHA-256 + subtle timingSafeEqual. */
async function secretsEqual(provided, expected) {
  if (typeof provided !== "string" || typeof expected !== "string" || expected.length < 16) {
    return false;
  }
  const enc = new TextEncoder();
  const [a, b] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(provided)),
    crypto.subtle.digest("SHA-256", enc.encode(expected)),
  ]);
  return crypto.subtle.timingSafeEqual(a, b);
}

/** Strip CR/LF and non-printable control chars so no value can inject MIME headers. */
function cleanHeader(value, maxLen = 140) {
  return String(value ?? "")
    .replace(/[\r\n\x00-\x1f\x7f]+/g, " ")
    .trim()
    .slice(0, maxLen);
}

function cleanText(value, maxLen = 160) {
  return String(value ?? "")
    .replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]+/g, "")
    .trim()
    .slice(0, maxLen);
}

function classifyAsset(name) {
  const low = name.toLowerCase();
  if (low.endsWith(".dmg")) return { key: "macos_dmg", label: "macOS (.dmg)", isInstaller: true };
  if (low.endsWith(".app.tar.gz")) return { key: "macos_ota", label: "macOS OTA (.app.tar.gz)", isInstaller: false };
  if (low.endsWith(".msi") || low.endsWith(".exe")) return { key: "windows_msi", label: "Windows (.msi)", isInstaller: true };
  if (low.endsWith(".appimage")) return { key: "linux_appimage", label: "Linux (.AppImage)", isInstaller: true };
  if (low.endsWith(".deb")) return { key: "linux_deb", label: "Linux (.deb)", isInstaller: true };
  return null;
}

function buildMimeMessage({ from, to, subject, textBody }) {
  const safeFrom = cleanHeader(from, 120);
  const safeTo = cleanHeader(to, 120);
  const safeSubject = cleanHeader(subject, 160);
  const msgId = `<muster-dl-${Date.now()}-${crypto.randomUUID()}@auralab.sh>`;
  const dateHeader = new Date().toUTCString();
  const normalizedBody = textBody.replace(/\r?\n/g, "\r\n");

  return [
    `From: Muster Downloads <${safeFrom}>`,
    `To: ${safeTo}`,
    `Subject: ${safeSubject}`,
    `Date: ${dateHeader}`,
    `Message-ID: ${msgId}`,
    "MIME-Version: 1.0",
    "Content-Type: text/plain; charset=utf-8",
    "Content-Transfer-Encoding: 8bit",
    "",
    normalizedBody,
  ].join("\r\n");
}

async function sendNotificationEmail(env, subject, textBody) {
  const from = env.FROM_EMAIL || "aura-downloads@auralab.sh";
  // The address is a Worker secret (`wrangler secret put TO_EMAIL`), not part of the source.
  const to = env.TO_EMAIL;
  if (!to) throw new Error("TO_EMAIL is not set: run `wrangler secret put TO_EMAIL`");
  const raw = buildMimeMessage({ from, to, subject, textBody });
  const msg = new EmailMessage(from, to, raw);
  await env.NOTIFY_EMAIL.send(msg);
}

function formatEtTime(now = new Date()) {
  try {
    return new Intl.DateTimeFormat("en-US", {
      timeZone: "America/New_York",
      dateStyle: "medium",
      timeStyle: "short",
    }).format(now) + " ET";
  } catch {
    return now.toISOString();
  }
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);

    if (request.method === "GET" && url.pathname === "/health") {
      return json({ ok: true, service: "muster-download-notifier" });
    }

    if (request.method !== "POST") {
      return json({ error: "method not allowed" }, 405);
    }

    if (url.pathname !== "/ingest" && url.pathname !== "/test") {
      return json({ error: "not found" }, 404);
    }

    // Strict Bearer token verification
    const authHeader = request.headers.get("Authorization") || "";
    const provided = authHeader.startsWith("Bearer ") ? authHeader.slice(7).trim() : "";
    if (!(await secretsEqual(provided, env.WEBHOOK_SECRET || ""))) {
      return json({ error: "unauthorized" }, 401);
    }

    const contentLen = Number(request.headers.get("Content-Length") || "0");
    if (Number.isFinite(contentLen) && contentLen > MAX_BODY_BYTES) {
      return json({ error: "payload too large" }, 413);
    }

    if (url.pathname === "/test") {
      const repo = cleanHeader(env.REPO_SLUG || "aura-lab-wm/muster", 80);
      const subject = "[Muster] Download email alerts are live";
      const body = [
        `Muster download email notifications are active for ${repo}.`,
        "",
        `Verified at: ${formatEtTime()}`,
        `Releases URL: https://github.com/${repo}/releases`,
        "",
        "You will automatically receive an email whenever a student downloads",
        "the macOS (.dmg), Windows (.msi), or Linux (.AppImage / .deb) release.",
      ].join("\n");
      await sendNotificationEmail(env, subject, body);
      return json({ ok: true, sent: true, to: env.TO_EMAIL });
    }

    // POST /ingest — diff GitHub Releases asset download counts against KV state
    const rawBody = await request.text();
    if (rawBody.length > MAX_BODY_BYTES) {
      return json({ error: "payload too large" }, 413);
    }

    let payload;
    try {
      payload = JSON.parse(rawBody);
    } catch {
      return json({ error: "invalid JSON" }, 400);
    }

    if (!payload || !Array.isArray(payload.releases)) {
      return json({ error: "expected { releases: [...] }" }, 400);
    }

    const prevRaw = await env.MUSTER_DOWNLOAD_STATE.get(STATE_KEY);
    const prevState = prevRaw ? JSON.parse(prevRaw) : null;
    const prevCounts = prevState?.counts || {};
    const nextCounts = { ...prevCounts };

    const deltas = [];
    const totalsByPlatform = {
      macos_dmg: 0,
      windows_msi: 0,
      linux_appimage: 0,
      linux_deb: 0,
      macos_ota: 0,
    };

    for (const rel of payload.releases.slice(0, MAX_RELEASES)) {
      const tag = cleanText(rel?.tag_name || rel?.tag || "", 48);
      if (!tag || !Array.isArray(rel?.assets)) continue;

      for (const asset of rel.assets.slice(0, MAX_ASSETS_PER_RELEASE)) {
        const name = cleanText(asset?.name || "", 120);
        const count = Number(asset?.download_count ?? asset?.downloads ?? 0);
        if (!name || !Number.isInteger(count) || count < 0) continue;

        const meta = classifyAsset(name);
        if (!meta) continue;

        totalsByPlatform[meta.key] += count;
        const compositeKey = `${tag}:${name}`;
        const prev = Number(prevCounts[compositeKey] ?? 0);
        nextCounts[compositeKey] = Math.max(prev, count);

        if (count > prev) {
          deltas.push({
            tag,
            name,
            label: meta.label,
            delta: count - prev,
            total: count,
            isInstaller: meta.isInstaller,
          });
        }
      }
    }

    const totalNew = deltas.reduce((acc, d) => acc + d.delta, 0);
    const totalInstallers =
      totalsByPlatform.macos_dmg +
      totalsByPlatform.windows_msi +
      totalsByPlatform.linux_appimage +
      totalsByPlatform.linux_deb;

    let emailed = false;
    if (totalNew > 0) {
      const repo = cleanHeader(env.REPO_SLUG || "aura-lab-wm/muster", 80);
      const osList = [...new Set(deltas.map((d) => d.label.split(" ")[0]))].join(", ");
      const subject = `[Muster] +${totalNew} new download${totalNew === 1 ? "" : "s"} (${osList}) · Total: ${totalInstallers}`;
      const lines = [
        `New Muster download${totalNew === 1 ? "" : "s"} detected on ${repo}`,
        `Time: ${formatEtTime()}`,
        "",
        "New downloads:",
        ...deltas.map((d) => `  +${d.delta}  ${d.label} — ${d.name} (${d.tag}, asset total: ${d.total})`),
        "",
        "Running totals across all releases:",
        `  Total student installers: ${totalInstallers}`,
        `    • macOS (.dmg):         ${totalsByPlatform.macos_dmg}`,
        `    • Windows (.msi):       ${totalsByPlatform.windows_msi}`,
        `    • Linux (.AppImage):    ${totalsByPlatform.linux_appimage}`,
        `    • Linux (.deb):         ${totalsByPlatform.linux_deb}`,
        `    • macOS OTA updates:    ${totalsByPlatform.macos_ota}`,
        "",
        `Releases: https://github.com/${repo}/releases`,
      ];

      await sendNotificationEmail(env, subject, lines.join("\n"));
      emailed = true;
    }

    await env.MUSTER_DOWNLOAD_STATE.put(
      STATE_KEY,
      JSON.stringify({
        updated_at: new Date().toISOString(),
        counts: nextCounts,
      }),
    );

    return json({
      ok: true,
      seeded: prevState === null,
      new_downloads: totalNew,
      emailed,
      total_installers: totalInstallers,
      deltas,
    });
  },
};
