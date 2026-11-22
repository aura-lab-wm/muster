#!/usr/bin/env python3
"""Rebuild every icon in this folder from the AURA Precision Instrument Dial & Kinetic Routing Core drawing.

    python3 apps/desktop/icons/build.py

Needs rsvg-convert, magick (ImageMagick) and iconutil (macOS). It writes the SVG sources
(source.svg, source-small.svg, source-macos.svg, tray/src/*.svg) and every raster derived from
them, with the file names and pixel sizes the Tauri bundle config and tray.rs expect.
Nothing else in the repo needs the generator at build time; the outputs are committed.
"""
import math, os, shutil, struct, subprocess, tempfile

os.environ["TMPDIR"] = "/tmp"
HERE = os.path.dirname(os.path.abspath(__file__))

# Anodized Obsidian-Carbon Chassis + Kinetic Emerald & Amber Signal Palette
CARBON_TOP = "#141d19"
CARBON_MID = "#0b110e"
CARBON_BOT = "#050807"
BEZEL_RING = "#23342c"
TRACK_RING = "#1b2822"
EMERALD = "#27d190"
EMERALD_DEEP = "#009658"
EMERALD_GLOW = "#27d190"
AMBER = "#f28c4e"
VIOLET = "#8b7cf6"
IVORY = "#f3f7f5"
SLATE = "#9cb0a6"


def body():
    """Big Sur body: an 824 px superellipse (n=5) centred in the 1024 grid, the standard inset."""
    a, n, pts = 412, 5, []
    for i in range(720):
        t = i / 720 * 2 * math.pi
        c, s = math.cos(t), math.sin(t)
        pts.append((512 + a * math.copysign(abs(c) ** (2 / n), c),
                    512 + a * math.copysign(abs(s) ** (2 / n), s)))
    return "M" + "L".join(f"{x:.1f} {y:.1f}" for x, y in pts) + "Z"


def polar(cx, cy, r, deg):
    rad = math.radians(deg)
    return cx + r * math.cos(rad), cy + r * math.sin(rad)


def arc_path(cx, cy, r, start_deg, end_deg):
    x0, y0 = polar(cx, cy, r, start_deg)
    x1, y1 = polar(cx, cy, r, end_deg)
    large = 1 if abs(end_deg - start_deg) > 180 else 0
    sweep = 1 if end_deg > start_deg else 0
    return f"M{x0:.1f} {y0:.1f} A{r} {r} 0 {large} {sweep} {x1:.1f} {y1:.1f}"


def instrument_mark(small=False):
    """The AURA Precision Instrument Dial & 3-Hop Kinetic Routing Core (Agent -> Model -> Provider):
    - Outer calibrated context-strata gauge arc (240 deg) with emerald live fill + amber compaction horizon tick.
    - Precision degree tick marks around the instrument bezel.
    - 3-node kinetic circuit routing triad converging into a glowing central emerald reticle with concentric wave rings.
    """
    cx, cy = 512, 512

    if small:
        # High-contrast optical weight for 16px - 44px sizes
        r_gauge = 330
        arc_bg = arc_path(cx, cy, r_gauge, 135, 405)
        arc_fg = arc_path(cx, cy, r_gauge, 135, 345)
        # 3 triad vertices: top (Model), bottom-left (Agent), bottom-right (Provider)
        tx, ty = polar(cx, cy, 205, -90)
        lx, ly = polar(cx, cy, 205, 150)
        rx, ry = polar(cx, cy, 205, 30)
        return (
            f'<circle cx="{cx}" cy="{cy}" r="365" fill="#090e0c" stroke="{BEZEL_RING}" stroke-width="18"/>'
            f'<path d="{arc_bg}" fill="none" stroke="{TRACK_RING}" stroke-width="54" stroke-linecap="round"/>'
            f'<path d="{arc_fg}" fill="none" stroke="url(#em_arc)" stroke-width="54" stroke-linecap="round"/>'
            f'<path d="M{lx:.1f} {ly:.1f} L{cx} {cy} L{rx:.1f} {ry:.1f} M{cx} {cy} L{tx:.1f} {ty:.1f}" '
            f'fill="none" stroke="{IVORY}" stroke-width="46" stroke-linecap="round" stroke-linejoin="round"/>'
            f'<circle cx="{lx:.1f}" cy="{ly:.1f}" r="48" fill="{IVORY}"/>'
            f'<circle cx="{rx:.1f}" cy="{ry:.1f}" r="48" fill="{IVORY}"/>'
            f'<circle cx="{tx:.1f}" cy="{ty:.1f}" r="54" fill="{EMERALD}"/>'
            f'<circle cx="{cx}" cy="{cy}" r="76" fill="{CARBON_MID}" stroke="{EMERALD}" stroke-width="36"/>'
            f'<circle cx="{cx}" cy="{cy}" r="26" fill="{IVORY}"/>'
        )

    # Full-detail precision instrument dial (64px - 1024px)
    r_bezel = 368
    r_gauge = 322
    r_inner_ring = 236
    r_triad = 204

    # 1. Engraved instrument well & ambient core glow
    well = (
        f'<circle cx="{cx}" cy="{cy}" r="{r_bezel}" fill="url(#well_grad)" stroke="url(#bezel_stroke)" stroke-width="8"/>'
        f'<circle cx="{cx}" cy="{cy}" r="265" fill="url(#core_glow)"/>'
        f'<circle cx="{cx}" cy="{cy}" r="{r_inner_ring}" fill="none" stroke="#1c2c24" stroke-width="3" stroke-dasharray="10 8"/>'
    )

    # 2. Calibrated telemetry tick marks around outer dial (from 135 deg to 405 deg)
    ticks = []
    for i in range(28):
        ang = 135 + i * (270 / 27)
        major = (i % 9 == 0)
        r0 = r_bezel - (18 if major else 14)
        r1 = r_bezel - (34 if major else 24)
        x0, y0 = polar(cx, cy, r0, ang)
        x1, y1 = polar(cx, cy, r1, ang)
        col = EMERALD if ang <= 335 else ("#f28c4e" if abs(ang - 365) < 6 else "#2e4339")
        w = 6 if major else 3.5
        ticks.append(f'<line x1="{x0:.1f}" y1="{y0:.1f}" x2="{x1:.1f}" y2="{y1:.1f}" stroke="{col}" stroke-width="{w}" stroke-linecap="round"/>')
    ticks_svg = "".join(ticks)

    # 3. Context Strata Telemetry Arc (135 deg to 405 deg total track; active emerald 135 -> 332; amber compaction tick at 368)
    arc_track = arc_path(cx, cy, r_gauge, 135, 405)
    arc_cache = arc_path(cx, cy, r_gauge, 135, 255)
    arc_active = arc_path(cx, cy, r_gauge, 135, 332)
    # Compaction threshold marker at ~85% of the 270-deg arc (135 + 230 = 365 deg)
    cx0, cy0 = polar(cx, cy, r_gauge - 28, 365)
    cx1, cy1 = polar(cx, cy, r_gauge + 28, 365)
    gauge_svg = (
        f'<path d="{arc_track}" fill="none" stroke="#15211b" stroke-width="34" stroke-linecap="round"/>'
        f'<path d="{arc_active}" fill="none" stroke="url(#em_arc)" stroke-width="34" stroke-linecap="round" filter="url(#emerald_bloom)"/>'
        f'<path d="{arc_cache}" fill="none" stroke="{IVORY}" stroke-opacity="0.22" stroke-width="12" stroke-linecap="round"/>'
        f'<line x1="{cx0:.1f}" y1="{cy0:.1f}" x2="{cx1:.1f}" y2="{cy1:.1f}" stroke="{AMBER}" stroke-width="11" stroke-linecap="round"/>'
    )

    # 4. 3-Hop Kinetic Routing Core (Agent [bottom-left] -> Model [top apex] -> Provider [bottom-right])
    tx, ty = polar(cx, cy, r_triad, -90)   # Model apex
    lx, ly = polar(cx, cy, r_triad, 148)   # Agent hop
    rx, ry = polar(cx, cy, r_triad, 32)    # Provider hop

    # Outer prism bridge wires + central kinetic spine wires
    wires_svg = (
        # Subtle closed prism Delta connecting Agent -> Model -> Provider
        f'<path d="M{lx:.1f} {ly:.1f} L{tx:.1f} {ty:.1f} L{rx:.1f} {ry:.1f}" '
        f'fill="none" stroke="{EMERALD}" stroke-opacity="0.32" stroke-width="12" stroke-linecap="round" stroke-linejoin="round"/>'
        f'<path d="M{lx:.1f} {ly:.1f} L{rx:.1f} {ry:.1f}" '
        f'fill="none" stroke="#263a31" stroke-width="10" stroke-dasharray="14 12" stroke-linecap="round"/>'
        # Primary high-current routing traces into central execution spine core
        f'<path d="M{lx:.1f} {ly:.1f} L{cx} {cy} L{rx:.1f} {ry:.1f}" '
        f'fill="none" stroke="{IVORY}" stroke-width="28" stroke-linecap="round" stroke-linejoin="round"/>'
        f'<path d="M{cx} {cy} L{tx:.1f} {ty:.1f}" '
        f'fill="none" stroke="url(#em_vertical)" stroke-width="32" stroke-linecap="round"/>'
    )

    # 5. Terminal Nodes & Central Execution Reticle
    nodes_svg = (
        # Bottom-left node (Agent)
        f'<circle cx="{lx:.1f}" cy="{ly:.1f}" r="42" fill="{CARBON_MID}" stroke="{IVORY}" stroke-width="20"/>'
        f'<circle cx="{lx:.1f}" cy="{ly:.1f}" r="12" fill="{EMERALD}"/>'
        # Bottom-right node (Provider)
        f'<circle cx="{rx:.1f}" cy="{ry:.1f}" r="42" fill="{CARBON_MID}" stroke="{IVORY}" stroke-width="20"/>'
        f'<circle cx="{rx:.1f}" cy="{ry:.1f}" r="12" fill="{EMERALD}"/>'
        # Top apex node (Active Model)
        f'<circle cx="{tx:.1f}" cy="{ty:.1f}" r="48" fill="{EMERALD}" filter="url(#emerald_bloom)"/>'
        f'<circle cx="{tx:.1f}" cy="{ty:.1f}" r="20" fill="{CARBON_MID}"/>'
        f'<circle cx="{tx:.1f}" cy="{ty:.1f}" r="9" fill="{IVORY}"/>'
        # Central Kinetic Spine Core Reticle
        f'<circle cx="{cx}" cy="{cy}" r="88" fill="{CARBON_MID}" stroke="{EMERALD}" stroke-width="24" filter="url(#emerald_bloom)"/>'
        f'<circle cx="{cx}" cy="{cy}" r="54" fill="none" stroke="{IVORY}" stroke-opacity="0.45" stroke-width="6" stroke-dasharray="14 10"/>'
        f'<circle cx="{cx}" cy="{cy}" r="26" fill="{IVORY}"/>'
    )

    return well + ticks_svg + gauge_svg + wires_svg + nodes_svg


def shared_defs():
    return (
        f'<linearGradient id="g" x1="0" y1="0" x2="0.2" y2="1">'
        f'<stop offset="0" stop-color="{CARBON_TOP}"/>'
        f'<stop offset="0.55" stop-color="{CARBON_MID}"/>'
        f'<stop offset="1" stop-color="{CARBON_BOT}"/>'
        f'</linearGradient>'
        f'<radialGradient id="well_grad" cx="50%" cy="42%" r="58%">'
        f'<stop offset="0%" stop-color="#13221b"/>'
        f'<stop offset="70%" stop-color="#09100d"/>'
        f'<stop offset="100%" stop-color="#060a08"/>'
        f'</radialGradient>'
        f'<radialGradient id="core_glow" cx="50%" cy="50%" r="50%">'
        f'<stop offset="0%" stop-color="{EMERALD}" stop-opacity="0.26"/>'
        f'<stop offset="65%" stop-color="{EMERALD_DEEP}" stop-opacity="0.06"/>'
        f'<stop offset="100%" stop-color="{EMERALD_DEEP}" stop-opacity="0"/>'
        f'</radialGradient>'
        f'<linearGradient id="bezel_stroke" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="#355245"/>'
        f'<stop offset="1" stop-color="#14201b"/>'
        f'</linearGradient>'
        f'<linearGradient id="em_arc" x1="0" y1="1" x2="1" y2="0">'
        f'<stop offset="0" stop-color="{EMERALD_DEEP}"/>'
        f'<stop offset="0.6" stop-color="{EMERALD}"/>'
        f'<stop offset="1" stop-color="#6ef7c2"/>'
        f'</linearGradient>'
        f'<linearGradient id="em_vertical" x1="0" y1="1" x2="0" y2="0">'
        f'<stop offset="0" stop-color="{IVORY}"/>'
        f'<stop offset="1" stop-color="{EMERALD}"/>'
        f'</linearGradient>'
        f'<filter id="emerald_bloom" x="-20%" y="-20%" width="140%" height="140%">'
        f'<feGaussianBlur in="SourceGraphic" stdDeviation="8" result="blur"/>'
        f'<feMerge><feMergeNode in="blur"/><feMergeNode in="SourceGraphic"/></feMerge>'
        f'</filter>'
    )


def app_svg(variant, small=False):
    defs = shared_defs()
    head = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">'
    if variant == "macos":  # flat full bleed, no alpha: macOS masks it
        return (f'{head}<defs>{defs}</defs><rect width="1024" height="1024" fill="url(#g)"/>'
                f'{scaled(instrument_mark(small))}</svg>\n')
    defs += ('<filter id="sh" x="-10%" y="-10%" width="120%" height="125%"><feGaussianBlur in="SourceAlpha" '
             'stdDeviation="16"/><feOffset dy="14"/><feComponentTransfer><feFuncA type="linear" slope="0.42"/>'
             '</feComponentTransfer></filter>'
             '<linearGradient id="h" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#27d190" '
             'stop-opacity=".32"/><stop offset=".5" stop-color="#fff" stop-opacity=".06"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient>'
             f'<clipPath id="c"><path d="{body()}"/></clipPath>')
    return (f'{head}<defs>{defs}</defs><path d="{body()}" fill="#000" filter="url(#sh)"/>'
            f'<path d="{body()}" fill="url(#g)"/><path d="{body()}" fill="none" stroke="url(#h)" '
            f'stroke-width="12" clip-path="url(#c)"/>{instrument_mark(small)}</svg>\n')


def scaled(inner):
    """The full-bleed square has no inset, so the mark is scaled up about the centre to keep
    the same share of the visible icon (macOS crops it to its own squircle)."""
    return f'<g transform="translate(512 512) scale(1.10) translate(-512 -512)">{inner}</g>'


# ---- tray glyphs: 36 grid, drawn at 18 pt ----
BADGE = "#ff9f0a"
NEEDS_GLYPH = "#7a7a80"
DOT = (29.8, 7.2)


def tray_svg(state):
    ink = NEEDS_GLYPH if state == "needs" else "#000000"
    # Precision 3-hop routing triad + outer gauge arc on the 36x36 menu bar grid
    arc = arc_path(18, 18.5, 13.8, 140, 345)
    shape = (
        f'<g fill="none" stroke="{ink}" stroke-linecap="round" stroke-linejoin="round">'
        f'<path d="{arc}" stroke-width="2.5"/>'
        f'<path d="M9.5 24.5 L18 18.5 L26.5 24.5 M18 18.5 L18 8.5" stroke-width="2.6"/>'
        f'</g>'
        f'<circle cx="9.5" cy="24.5" r="2.5" fill="{ink}"/>'
        f'<circle cx="26.5" cy="24.5" r="2.5" fill="{ink}"/>'
        f'<circle cx="18" cy="8.5" r="2.8" fill="{ink}"/>'
        f'<circle cx="18" cy="18.5" r="3.4" fill="{ink}"/>'
    )
    masks = ""
    if state == "idle":
        extra = ""
    else:
        masks = (f'<mask id="cut"><rect width="36" height="36" fill="#fff"/>'
                 f'<circle cx="{DOT[0]}" cy="{DOT[1]}" r="6.2" fill="#000"/></mask>')
        shape = f'<g mask="url(#cut)">{shape}</g>'
        extra = (f'<circle cx="{DOT[0]}" cy="{DOT[1]}" r="4.2" fill="#000000"/>' if state == "live"
                 else f'<circle cx="{DOT[0]}" cy="{DOT[1]}" r="4.6" fill="{BADGE}"/>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 36 36" width="44" height="44">'
            f'<defs>{masks}</defs>{shape}{extra}</svg>\n')


def write_ico(pngs, out):
    """An .ico whose members are PNG files (what Windows and Tauri expect), one per input."""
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
    with open(os.path.join(HERE, path), "w") as f:
        f.write(text)


def png(svg, out, px):
    subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px), os.path.join(HERE, svg),
                    "-o", os.path.join(HERE, out)], check=True)


def write_icns(iset, out):
    """Write a standard macOS .icns file from the rendered PNGs in icon.iconset."""
    mapping = [
        (b"icp4", "icon_16x16.png"),
        (b"ic11", "icon_16x16@2x.png"),
        (b"icp5", "icon_32x32.png"),
        (b"ic12", "icon_32x32@2x.png"),
        (b"ic07", "icon_128x128.png"),
        (b"ic13", "icon_128x128@2x.png"),
        (b"ic08", "icon_256x256.png"),
        (b"ic14", "icon_256x256@2x.png"),
        (b"ic09", "icon_512x512.png"),
        (b"ic10", "icon_512x512@2x.png"),
    ]
    chunks = []
    for tag, fname in mapping:
        data = open(os.path.join(iset, fname), "rb").read()
        chunks.append(tag + struct.pack(">I", 8 + len(data)) + data)
    body_bytes = b"".join(chunks)
    with open(out, "wb") as f:
        f.write(b"icns" + struct.pack(">I", 8 + len(body_bytes)) + body_bytes)


def main():
    write("source.svg", app_svg("plate"))
    write("source-small.svg", app_svg("plate", small=True))
    write("source-macos.svg", app_svg("macos"))
    write("source-macos-small.svg", app_svg("macos", small=True))
    names = {"idle": "idle-template", "live": "live", "needs": "needs"}
    for st, n in names.items():
        write(f"tray/src/{n}.svg", tray_svg(st))
        png(f"tray/src/{n}.svg", f"tray/{n}.png", 44)

    def plate(out, px):
        png("source-small.svg" if px <= 44 else "source.svg", out, px)

    plate("source-1024.png", 1024)
    png("source-macos.svg", "source-macos-1024.png", 1024)
    for out, px in [("icon.png", 512), ("128x128.png", 128), ("128x128@2x.png", 256), ("64x64.png", 64),
                    ("32x32.png", 32), ("StoreLogo.png", 50)] + \
                   [(f"Square{n}x{n}Logo.png", n) for n in (30, 44, 71, 89, 107, 142, 150, 284, 310)]:
        plate(out, px)
    subprocess.run(["magick", os.path.join(HERE, "source-macos-1024.png"), "-background", CARBON_BOT,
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
                subprocess.run(["magick", out, "-background", CARBON_BOT, "-alpha", "remove", "-alpha", "on",
                                "-define", "png:color-type=6", out], check=True)
        icns_out = os.path.join(HERE, "icon.icns")
        subprocess.run(["iconutil", "-c", "icns", iset, "-o", icns_out], check=True)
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
