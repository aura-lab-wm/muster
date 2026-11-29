#!/usr/bin/env python3
"""Build the Muster command-line program and pack it for a release.

    python3 scripts/package-cli.py --target aarch64-apple-darwin

Steps:
  1. `cargo build --release -p muster --target <target>` (skipped with --no-build).
  2. Pack `muster-<version>-<target>.tar.gz` (`.zip` for Windows targets) in --out-dir. The
     archive holds one folder with `muster`, `partita` and `aura` (its two earlier names, kept for
     one release), LICENSE and a short README.
  3. Write `SHA256SUMS-cli-<target>.txt` next to it, in the format of the release's other
     SHA256SUMS files: `<hex digest>  <file name>`.
  4. Unpack the archive into a scratch folder, run `--version` of each of the three programs
     from the unpacked copy, and check that each prints the release version.

The version comes from apps/desktop/tauri.conf.json, the same file the release workflow's `meta`
job reads, unless --version is given (the workflow passes the version `meta` worked out).
The build sets MUSTER_APP_VERSION to that version, so the binaries print it (see VERSION in
crates/muster/src/lib.rs).
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BINARIES = ("muster", "partita", "aura")
VERSION_RE = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?")

README_TEMPLATE = """\
Muster {version} command line ({target})

Files
  {muster}   the command
  {partita}  the same program under its earlier name, kept for one release
  {aura}     the same program under its first name, kept for one release
  LICENSE

Put the folder on your PATH, or copy the files to a folder that is already on it.
Then run:  muster --version

The program is not code-signed. On macOS, a copy downloaded with a browser is quarantined:
  xattr -d com.apple.quarantine muster partita aura

Checksum: compare the SHA-256 of the archive with the line in SHA256SUMS.txt on the release page.
More: https://github.com/aura-lab-wm/muster#get-the-command-line-from-a-release
"""


def is_windows(target: str) -> bool:
    return "windows" in target


def exe(name: str, target: str) -> str:
    return name + (".exe" if is_windows(target) else "")


def read_version(conf: Path) -> str:
    return json.loads(conf.read_text(encoding="utf-8"))["version"].strip()


def clean_version(raw: str) -> str:
    version = raw.strip().removeprefix("v")
    if not VERSION_RE.fullmatch(version):
        raise SystemExit(f"Invalid release version: {version!r}")
    return version


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def sums_line(path: Path) -> str:
    return f"{sha256_file(path)}  {path.name}\n"


def build(target: str, version: str) -> None:
    subprocess.run(
        ["cargo", "build", "--release", "-p", "muster", "--target", target],
        cwd=ROOT,
        env={**os.environ, "MUSTER_APP_VERSION": version},
        check=True,
    )


def default_bin_dir(target: str) -> Path:
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
    return target_dir / target / "release"


def pack_tar_gz(dest: Path, folder: str, members: list[tuple[str, bytes, int]]) -> None:
    """Write a reproducible tar.gz: fixed owner, fixed time, no file name in the gzip header."""
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for name, data, mode in members:
            info = tarfile.TarInfo(f"{folder}/{name}")
            info.size = len(data)
            info.mode = mode
            info.mtime = 0
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            tar.addfile(info, io.BytesIO(data))
    with dest.open("wb") as out:
        with gzip.GzipFile(filename="", mode="wb", fileobj=out, mtime=0) as gz:
            gz.write(raw.getvalue())


def pack_zip(dest: Path, folder: str, members: list[tuple[str, bytes, int]]) -> None:
    with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as z:
        for name, data, _mode in members:
            info = zipfile.ZipInfo(f"{folder}/{name}", date_time=(1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            z.writestr(info, data)


def unpack(archive: Path, into: Path) -> None:
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as z:
            z.extractall(into)
        return
    with tarfile.open(archive, "r:gz") as tar:
        if hasattr(tarfile, "data_filter"):
            tar.extractall(into, filter="data")
        else:
            tar.extractall(into)


def smoke_test(archive: Path, folder: str, target: str, version: str) -> list[str]:
    """Unpack the archive somewhere else and run all three programs; each must print the release
    version. Returns their version lines."""
    lines = []
    with tempfile.TemporaryDirectory(prefix="muster-cli-smoke-") as tmp:
        unpack(archive, Path(tmp))
        for name in BINARIES:
            path = Path(tmp) / folder / exe(name, target)
            if not path.is_file():
                raise SystemExit(f"smoke test: {path.name} is missing from the archive")
            out = subprocess.run(
                [str(path), "--version"], capture_output=True, text=True, timeout=60
            )
            line = out.stdout.strip()
            # The CLI prints its own name for every binary: "muster <version>".
            if out.returncode != 0 or line != f"muster {version}":
                raise SystemExit(
                    f"smoke test: `{path.name} --version` exited {out.returncode}: "
                    f"{line!r} {out.stderr.strip()!r}"
                )
            lines.append(f"{path.name}: {line}")
    return lines


def package(
    target: str, version: str, out_dir: Path, bin_dir: Path
) -> tuple[Path, Path, list[str]]:
    folder = f"muster-{version}-{target}"
    members: list[tuple[str, bytes, int]] = []
    for name in BINARIES:
        path = bin_dir / exe(name, target)
        if not path.is_file():
            raise SystemExit(f"binary not found: {path}")
        members.append((exe(name, target), path.read_bytes(), 0o755))
    members.append(("LICENSE", (ROOT / "LICENSE").read_bytes(), 0o644))
    readme = README_TEMPLATE.format(
        version=version,
        target=target,
        muster=exe("muster", target),
        partita=exe("partita", target),
        aura=exe("aura", target),
    )
    members.append(("README.txt", readme.encode("utf-8"), 0o644))

    out_dir.mkdir(parents=True, exist_ok=True)
    if is_windows(target):
        archive = out_dir / f"{folder}.zip"
        pack_zip(archive, folder, members)
    else:
        archive = out_dir / f"{folder}.tar.gz"
        pack_tar_gz(archive, folder, members)

    sums = out_dir / f"SHA256SUMS-cli-{target}.txt"
    sums.write_text(sums_line(archive), encoding="utf-8", newline="\n")
    versions = smoke_test(archive, folder, target, version)
    return archive, sums, versions


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--target", required=True, help="Rust target triple, e.g. aarch64-apple-darwin")
    ap.add_argument("--version", help="release version (default: apps/desktop/tauri.conf.json)")
    ap.add_argument("--out-dir", default=str(ROOT / "dist"))
    ap.add_argument("--no-build", action="store_true", help="pack binaries that are already built")
    ap.add_argument("--bin-dir", help="folder with the built binaries (default: target/<target>/release)")
    args = ap.parse_args(argv)

    version = clean_version(args.version or read_version(ROOT / "apps/desktop/tauri.conf.json"))
    if not args.no_build:
        build(args.target, version)
    bin_dir = Path(args.bin_dir) if args.bin_dir else default_bin_dir(args.target)
    archive, sums, versions = package(args.target, version, Path(args.out_dir), bin_dir)

    print(f"archive:  {archive}")
    print(f"checksum: {sums.read_text(encoding='utf-8').strip()}")
    for line in versions:
        print(f"smoke:    {line}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
