import type { UpdateStatusDoc } from "../api/types";

/**
 * The top bar's update chip. "Restart" only when a restart runs the update: it replaced the AppImage Muster runs from
 * (`ready_to_restart`). Nothing installs a staged macOS bundle or Windows installer, so `downloaded` says downloaded.
 */
export function updateChip(status: UpdateStatusDoc["status"], version: string): { ready: boolean; label: string; title: string } {
  const raw = version.trim();
  const ver = raw ? (raw.startsWith("v") ? raw : `v${raw}`) : "";
  const the = ver ? `Update ${ver}` : "The update";
  switch (status) {
    case "ready_to_restart":
      return { ready: true, label: ver ? `Restart ${ver}` : "Restart to update", title: `${the} is installed: restart Muster to run it` };
    case "downloaded":
      return { ready: false, label: ver ? `${ver} downloaded` : "Update downloaded", title: `${the} is downloaded and checked, not installed — open Setup & updates` };
    case "downloading":
      return { ready: false, label: ver ? `Downloading ${ver}` : "Downloading update", title: `Downloading ${the.toLowerCase()}` };
    default:
      return { ready: false, label: ver ? `Update ${ver}` : "Update available", title: `${the} is available — open Setup & updates` };
  }
}
