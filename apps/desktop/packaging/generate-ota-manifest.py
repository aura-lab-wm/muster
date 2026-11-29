#!/usr/bin/env python3
"""Generate Muster OTA update manifest (latest.json) with SHA-256 checksums."""
from __future__ import annotations

import argparse
import hashlib
import json
from datetime import datetime, timezone
from pathlib import Path

ARCH_TO_PLATFORM = {
    "arm64": "darwin-aarch64",
    "aarch64": "darwin-aarch64",
    "darwin-aarch64": "darwin-aarch64",
    "x86_64": "darwin-x86_64",
    "amd64": "darwin-x86_64",
    "x64": "darwin-x86_64",
    "darwin-x86_64": "darwin-x86_64",
}


def sha256_file(path: Path) -> str:
    if not path.is_file():
        raise FileNotFoundError(f"Artifact not found: {path}")
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def normalize_version(version: str) -> str:
    cleaned = version.strip()
    if cleaned.startswith("v") and len(cleaned) > 1 and cleaned[1].isdigit():
        return cleaned[1:]
    return cleaned


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate Muster macOS OTA latest.json manifest.")
    parser.add_argument("--version", required=True, help="Release version (e.g. 0.9.0)")
    parser.add_argument("--arch", required=True, choices=["arm64", "x86_64", "aarch64"], help="Target CPU arch")
    parser.add_argument("--tarball", required=True, type=Path, help="Path to .app.tar.gz update archive")
    parser.add_argument("--dmg", required=True, type=Path, help="Path to .dmg installer")
    parser.add_argument("--base-url", required=True, help="Base download URL (e.g. GitHub release download URL)")
    parser.add_argument("--notes", default="", help="Release notes markdown/text")
    parser.add_argument("--out", required=True, type=Path, help="Output path for latest.json")
    parser.add_argument("--pub-date", default=None, help="Optional ISO-8601 UTC timestamp override")
    parser.add_argument("--merge", action="store_true", help="Merge platform entry into existing latest.json if present")
    args = parser.parse_args()

    platform_key = ARCH_TO_PLATFORM[args.arch]
    tarball_path = args.tarball.resolve()
    dmg_path = args.dmg.resolve()

    tarball_sha = sha256_file(tarball_path)
    dmg_sha = sha256_file(dmg_path)

    base_url = args.base_url.rstrip("/")
    pub_date = args.pub_date or datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    version = normalize_version(args.version)

    platform_entry = {
        "url": f"{base_url}/{tarball_path.name}",
        "sha256": tarball_sha,
        "dmg_url": f"{base_url}/{dmg_path.name}",
        "dmg_sha256": dmg_sha,
    }

    manifest: dict = {}
    if args.merge and args.out.is_file():
        manifest = json.loads(args.out.read_text(encoding="utf-8"))

    platforms = manifest.get("platforms", {}) if isinstance(manifest.get("platforms"), dict) else {}
    platforms[platform_key] = platform_entry

    payload = {
        "version": version,
        "pub_date": pub_date,
        "notes": args.notes,
        "platforms": platforms,
    }

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    print(f"Wrote OTA manifest: {args.out}")
    print(f"  platform: {platform_key}")
    print(f"  tarball sha256: {tarball_sha}")
    print(f"  dmg     sha256: {dmg_sha}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
