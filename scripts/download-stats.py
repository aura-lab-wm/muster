#!/usr/bin/env python3
"""Fetch per-OS and per-release download counts for AURA from GitHub Releases.

Zero external dependencies (Python 3 stdlib only). Uses `GITHUB_TOKEN` or `GH_TOKEN`
if set (otherwise queries the public GitHub REST API directly).

Usage:
    python3 scripts/download-stats.py
    python3 scripts/download-stats.py --json
    python3 scripts/download-stats.py --csv
"""

from __future__ import annotations

import argparse
import csv
import json
import os
import shutil
import subprocess
import sys
import urllib.error
import urllib.request
from datetime import datetime, timezone

DEFAULT_REPO = "aura-lab-wm/project-aura-ai"


def resolve_token() -> str | None:
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        return token.strip()
    if shutil.which("gh"):
        try:
            out = subprocess.check_output(
                ["gh", "auth", "token"],
                stderr=subprocess.DEVNULL,
                text=True,
                timeout=5,
            ).strip()
            if out:
                return out
        except Exception:
            pass
    return None


def classify_asset(name: str) -> str:
    low = name.lower()
    if low.endswith(".dmg"):
        return "macos_dmg"
    if low.endswith(".app.tar.gz"):
        return "macos_ota"
    if low.endswith(".msi") or low.endswith(".exe"):
        return "windows_msi"
    if low.endswith(".appimage"):
        return "linux_appimage"
    if low.endswith(".deb"):
        return "linux_deb"
    return "other"


def fetch_releases(repo: str) -> list[dict]:
    url = f"https://api.github.com/repos/{repo}/releases?per_page=100"
    headers = {
        "Accept": "application/vnd.github+json",
        "User-Agent": "aura-download-stats/1.0",
    }
    token = resolve_token()
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        raise SystemExit(f"GitHub API error {e.code}: {e.reason}") from e
    except urllib.error.URLError as e:
        raise SystemExit(f"Network error contacting GitHub API: {e.reason}") from e


def summarize(releases: list[dict]) -> dict:
    totals = {
        "macos_dmg": 0,
        "windows_msi": 0,
        "linux_appimage": 0,
        "linux_deb": 0,
        "macos_ota": 0,
        "other": 0,
    }
    rows = []
    for rel in releases:
        tag = rel.get("tag_name") or "(untagged)"
        published = (rel.get("published_at") or "")[:10]
        counts = {k: 0 for k in totals}
        assets = []
        for a in rel.get("assets", []):
            name = a.get("name", "")
            dl = int(a.get("download_count", 0))
            kind = classify_asset(name)
            counts[kind] += dl
            totals[kind] += dl
            assets.append({"name": name, "kind": kind, "downloads": dl})
        installers = (
            counts["macos_dmg"]
            + counts["windows_msi"]
            + counts["linux_appimage"]
            + counts["linux_deb"]
        )
        rows.append(
            {
                "tag": tag,
                "published": published,
                "installers": installers,
                **counts,
                "assets": assets,
            }
        )

    total_installers = (
        totals["macos_dmg"]
        + totals["windows_msi"]
        + totals["linux_appimage"]
        + totals["linux_deb"]
    )
    return {
        "checked_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "total_installers": total_installers,
        "totals": totals,
        "releases": rows,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Report AURA GitHub Release download counts.")
    parser.add_argument("--repo", default=DEFAULT_REPO, help=f"GitHub repo (default: {DEFAULT_REPO})")
    parser.add_argument("--json", action="store_true", help="Emit JSON summary")
    parser.add_argument("--csv", action="store_true", help="Emit CSV rows (one per release)")
    args = parser.parse_args()

    summary = summarize(fetch_releases(args.repo))

    if args.json:
        print(json.dumps(summary, indent=2))
        return 0

    if args.csv:
        w = csv.writer(sys.stdout)
        w.writerow(["checked_at", "tag", "published", "installers", "macos_dmg", "windows_msi", "linux_appimage", "linux_deb", "macos_ota"])
        for r in summary["releases"]:
            w.writerow([
                summary["checked_at"],
                r["tag"],
                r["published"],
                r["installers"],
                r["macos_dmg"],
                r["windows_msi"],
                r["linux_appimage"],
                r["linux_deb"],
                r["macos_ota"],
            ])
        return 0

    print(f"AURA Release Downloads · {args.repo} · {summary['checked_at']}")
    print()
    if not summary["releases"]:
        print("No GitHub Releases published yet.")
        return 0

    header = f"{'RELEASE':<12} {'DATE':<12} {'TOTAL':>7} {'macOS':>7} {'Win':>7} {'AppImg':>7} {'deb':>7} {'OTA':>7}"
    print(header)
    print("-" * len(header))
    for r in summary["releases"]:
        print(
            f"{r['tag']:<12} {r['published']:<12} {r['installers']:>7} "
            f"{r['macos_dmg']:>7} {r['windows_msi']:>7} "
            f"{r['linux_appimage']:>7} {r['linux_deb']:>7} {r['macos_ota']:>7}"
        )
    print("-" * len(header))
    t = summary["totals"]
    print(
        f"{'ALL':<12} {'':<12} {summary['total_installers']:>7} "
        f"{t['macos_dmg']:>7} {t['windows_msi']:>7} "
        f"{t['linux_appimage']:>7} {t['linux_deb']:>7} {t['macos_ota']:>7}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
