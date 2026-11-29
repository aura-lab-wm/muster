#!/usr/bin/env python3
"""Rebuild every icon in this folder using the official AURA Lab logo (`web/src/assets/muster-mark-on-chrome.svg`).

    python3 apps/desktop/icons/build.py

Needs rsvg-convert, magick (ImageMagick) and iconutil (macOS). It writes the SVG sources
(source.svg, source-small.svg, source-macos.svg, tray/src/*.svg) and every raster derived from
them, with the file names and pixel sizes the Tauri bundle config and tray.rs expect.
Nothing else in the repo needs the generator at build time; the outputs are committed.
"""
import math, os, re, shutil, struct, subprocess, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
OFFICIAL_MARK = os.path.normpath(os.path.join(HERE, "../../../web/src/assets/muster-mark-on-chrome.svg"))

# Deep Anodized Obsidian-Emerald Field matching AURA Lab's official palette
BG_TOP = "#14221c"
BG_MID = "#0b1310"
BG_BOT = "#060a08"
GLOW_MINT = "#75ccb1"


def load_official_mark_inner():
    """Extract the <g> layers from web/src/assets/muster-mark-on-chrome.svg (viewBox 0 0 884 763)."""
    raw = open(OFFICIAL_MARK, "r", encoding="utf-8").read()
    m = re.search(r"<svg[^>]*>([\s\S]*?)</svg>", raw)
    if not m:
        raise RuntimeError(f"Could not parse SVG inner content from {OFFICIAL_MARK}")
    return m.group(1).strip()


def rounded_squircle(cx=512, cy=512, half=412, n=4.2):
    """Smooth, rounder continuous-corner macOS squircle (n=4.2) for non-macOS PNG plates & previews."""
    pts = []
    for i in range(720):
        t = i / 720 * 2 * math.pi
        c, s = math.cos(t), math.sin(t)
        pts.append((cx + half * math.copysign(abs(c) ** (2 / n), c),
                    cy + half * math.copysign(abs(s) ** (2 / n), s)))
    return "M" + "L".join(f"{x:.1f} {y:.1f}" for x, y in pts) + "Z"


def mark_group(mark_inner, scale, cy_offset=0):
    """Center the official AURA Lab mark (884 x 763) cleanly inside the 1024 x 1024 canvas."""
    w, h = 884.0, 763.0
    tx = 512.0 - (w * scale) / 2.0
    ty = 512.0 - (h * scale) / 2.0 + cy_offset
    return f'<g transform="translate({tx:.2f} {ty:.2f}) scale({scale:.5f})">{mark_inner}</g>'


def shared_defs():
    return (
        f'<linearGradient id="bg" x1="0" y1="0" x2="0.15" y2="1">'
        f'<stop offset="0" stop-color="{BG_TOP}"/>'
        f'<stop offset="0.52" stop-color="{BG_MID}"/>'
        f'<stop offset="1" stop-color="{BG_BOT}"/>'
        f'</linearGradient>'
        f'<radialGradient id="muster_glow" cx="50%" cy="46%" r="52%">'
        f'<stop offset="0%" stop-color="{GLOW_MINT}" stop-opacity="0.24"/>'
        f'<stop offset="55%" stop-color="{GLOW_MINT}" stop-opacity="0.06"/>'
        f'<stop offset="100%" stop-color="{GLOW_MINT}" stop-opacity="0"/>'
        f'</radialGradient>'
        f'<linearGradient id="rim" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="#75ccb1" stop-opacity="0.34"/>'
        f'<stop offset="0.45" stop-color="#ffffff" stop-opacity="0.08"/>'
        f'<stop offset="1" stop-color="#ffffff" stop-opacity="0"/>'
        f'</linearGradient>'
    )


def app_svg(variant, mark_inner, small=False):
    defs = shared_defs()
    head = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">'
    if variant == "macos":
        # Full-bleed opaque 1024x1024 canvas: macOS applies the exact native squircle mask & alignment
        # shared by every other Dock app. Optical fill ~74% so the logo breathes inside the rounded corners.
        sc = 0.84 if small else 0.78
        return (
            f'{head}<defs>{defs}</defs>'
            f'<rect width="1024" height="1024" fill="url(#bg)"/>'
            f'<circle cx="512" cy="492" r="420" fill="url(#muster_glow)"/>'
            f'{mark_group(mark_inner, sc)}'
            f'</svg>\n'
        )
    # Plate PNG variant (512/128/favicon/etc.): rounder squircle (n=4.2) with soft shadow & subtle glass rim
    sq = rounded_squircle(512, 512, 416, n=4.2)
    defs += (
        '<filter id="sh" x="-10%" y="-10%" width="120%" height="125%">'
        '<feGaussianBlur in="SourceAlpha" stdDeviation="16"/>'
        '<feOffset dy="12"/>'
        '<feComponentTransfer><feFuncA type="linear" slope="0.36"/></feComponentTransfer>'
        '</filter>'
        f'<clipPath id="c"><path d="{sq}"/></clipPath>'
    )
    sc = 0.74 if small else 0.68
    return (
        f'{head}<defs>{defs}</defs>'
        f'<path d="{sq}" fill="#000" filter="url(#sh)"/>'
        f'<g clip-path="url(#c)">'
        f'<rect width="1024" height="1024" fill="url(#bg)"/>'
        f'<circle cx="512" cy="492" r="370" fill="url(#muster_glow)"/>'
        f'{mark_group(mark_inner, sc)}'
        f'</g>'
        f'<path d="{sq}" fill="none" stroke="url(#rim)" stroke-width="10"/>'
        f'</svg>\n'
    )


# ---- tray glyphs: 36 grid, drawn at 18 pt using the official AURA Lab mark silhouette ----
BADGE = "#ff9f0a"
NEEDS_GLYPH = "#7a7a80"
DOT = (29.8, 7.2)


def tray_svg(state, mark_inner):
    ink = NEEDS_GLYPH if state == "needs" else "#000000"
    mono = re.sub(r'fill="#[0-9a-fA-F]+"', f'fill="{ink}"', mark_inner)
    # Scale 884x763 cleanly into 30x26 centered in 36x36
    sc = 30.0 / 884.0
    tx = (36.0 - 884.0 * sc) / 2.0
    ty = (36.0 - 763.0 * sc) / 2.0
    shape = f'<g transform="translate({tx:.2f} {ty:.2f}) scale({sc:.5f})">{mono}</g>'
    masks = ""
    if state == "idle":
        extra = ""
    else:
        masks = (f'<mask id="cut"><rect width="36" height="36" fill="#fff"/>'
                 f'<circle cx="{DOT[0]}" cy="{DOT[1]}" r="6.0" fill="#000"/></mask>')
        shape = f'<g mask="url(#cut)">{shape}</g>'
        extra = (f'<circle cx="{DOT[0]}" cy="{DOT[1]}" r="4.0" fill="#000000"/>' if state == "live"
                 else f'<circle cx="{DOT[0]}" cy="{DOT[1]}" r="4.4" fill="{BADGE}"/>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 36 36" width="44" height="44">'
            f'<defs>{masks}</defs>{shape}{extra}</svg>\n')


def write_ico(pngs, out):
    blobs = [open(p, "rb").read() for p in pngs]
    head = struct.pack("<HHH", 0, 1, len(blobs))
    off = 6 + 16 * len(blobs)
    entries = b""
    for p, b in zip(pngs, blobs):
        w, h = struct.unpack(">II", b[16:24])
        entries += struct.pack("<BBBBHHII", w % 256, h % 256, 0, 0, 1, 32, len(b), off)
        off += len(b)
    with open(out, "wb") as f:
        f.write(head + entries + b"".join(blobs))


def write(path, text):
    with open(os.path.join(HERE, path), "w", encoding="utf-8") as f:
        f.write(text)


def png(svg, out, px):
    subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px), os.path.join(HERE, svg),
                    "-o", os.path.join(HERE, out)], check=True)


def main():
    mark_inner = load_official_mark_inner()
    write("source.svg", app_svg("plate", mark_inner))
    write("source-small.svg", app_svg("plate", mark_inner, small=True))
    write("source-macos.svg", app_svg("macos", mark_inner))
    write("source-macos-small.svg", app_svg("macos", mark_inner, small=True))
    names = {"idle": "idle-template", "live": "live", "needs": "needs"}
    for st, n in names.items():
        write(f"tray/src/{n}.svg", tray_svg(st, mark_inner))
        png(f"tray/src/{n}.svg", f"tray/{n}.png", 44)

    def plate(out, px):
        png("source-small.svg" if px <= 44 else "source.svg", out, px)

    plate("source-1024.png", 1024)
    png("source-macos.svg", "source-macos-1024.png", 1024)
    for out, px in [("icon.png", 512), ("128x128.png", 128), ("128x128@2x.png", 256), ("64x64.png", 64),
                    ("32x32.png", 32), ("StoreLogo.png", 50)] + \
                   [(f"Square{n}x{n}Logo.png", n) for n in (30, 44, 71, 89, 107, 142, 150, 284, 310)]:
        plate(out, px)
    subprocess.run(["magick", os.path.join(HERE, "source-macos-1024.png"), "-background", BG_BOT,
                    "-alpha", "remove", "-alpha", "on", "-define", "png:color-type=6",
                    os.path.join(HERE, "source-macos-1024.png")], check=True)

    with tempfile.TemporaryDirectory() as tmp:
        iset = os.path.join(tmp, "icon.iconset")
        os.mkdir(iset)
        for base in (16, 32, 128, 256, 512):
            for scale, suffix in ((1, ""), (2, "@2x")):
                px = base * scale
                svg = "source-macos-small.svg" if px <= 44 else "source-macos.svg"
                out = os.path.join(iset, f"icon_{base}x{base}{suffix}.png")
                subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px), os.path.join(HERE, svg), "-o", out], check=True)
                subprocess.run(["magick", out, "-background", BG_BOT, "-alpha", "remove", "-alpha", "on",
                                "-define", "png:color-type=6", out], check=True)
        subprocess.run(["iconutil", "-c", "icns", iset, "-o", os.path.join(HERE, "icon.icns")], check=True)
        ico = []
        for px in (32, 16, 24, 48, 64, 256):
            p = os.path.join(tmp, f"{px}.png")
            subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px),
                            os.path.join(HERE, "source-small.svg" if px <= 44 else "source.svg"), "-o", p], check=True)
            ico.append(p)
        write_ico(ico, os.path.join(HERE, "icon.ico"))

    shutil.copyfile(os.path.join(HERE, "128x128.png"), os.path.join(HERE, "../../../web/public/app-icon.png"))


if __name__ == "__main__":
    main()
