#!/usr/bin/env python3
"""Rebuild every icon in this folder from the Route drawing below.

    python3 apps/desktop/icons/build.py

Needs rsvg-convert, magick (ImageMagick) and iconutil (macOS). It writes the SVG sources
(source.svg, source-small.svg, source-macos.svg, tray/src/*.svg) and every raster derived from
them, with the file names and pixel sizes the Tauri bundle config and tray.rs expect.
Nothing else in the repo needs the generator at build time; the outputs are committed.
"""
import math, os, shutil, struct, subprocess, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
OFFWHITE, GREEN = "#eef2ef", "#27d190"
GRAPHITE = ("#363d3a", "#171b1a")  # field gradient, top to bottom


def body():
    """Big Sur body: an 824 px superellipse (n=5) centred in the 1024 grid, the standard inset."""
    a, n, pts = 412, 5, []
    for i in range(720):
        t = i / 720 * 2 * math.pi
        c, s = math.cos(t), math.sin(t)
        pts.append((512 + a * math.copysign(abs(c) ** (2 / n), c),
                    512 + a * math.copysign(abs(s) ** (2 / n), s)))
    return "M" + "L".join(f"{x:.1f} {y:.1f}" for x, y in pts) + "Z"


def route(small=False):
    """The Route mark on the 1024 grid. Two off-white legs (agent, provider) run into a green
    node; a green bar (the model) sits between them. The legs stop short of the node, leaving a
    graphite gap ring around it, which is what makes it a node and not the point of a letter A.
    The small variant has heavier strokes and no gap ring so it stays solid at 16 to 44 px."""
    if small:
        w, bar_w, ax, ay, r, gap, by, bx = 112, 104, 300, 296, 112, 0, 590, 392
        ax_l, ax_r, y_end = 262, 762, 760
    else:
        w, bar_w, ax, ay, r, gap, by, bx = 88, 84, 300, 300, 94, 24, 580, 372
        ax_l, ax_r, y_end = 268, 756, 770
    cx = 512
    legs = (f'<path d="M{ax_l} {y_end}L{cx} {ay}M{ax_r} {y_end}L{cx} {ay}" fill="none" '
            f'stroke="{OFFWHITE}" stroke-width="{w}" stroke-linecap="round"/>')
    if gap:
        legs = (f'<mask id="gap"><rect width="1024" height="1024" fill="#fff"/>'
                f'<circle cx="{cx}" cy="{ay}" r="{r + gap}" fill="#000"/></mask><g mask="url(#gap)">{legs}</g>')
    # the bar ends sit inside the legs' outer edges
    slope = (cx - ax_l) / (y_end - ay)
    half = (by - ay) * slope
    x0, x1 = cx - half + (bar_w / 2) * 0.0, cx + half
    if small:
        x0, x1 = cx - half + 6, cx + half - 6
    bar = (f'<path d="M{x0:.0f} {by}H{x1:.0f}" stroke="{GREEN}" stroke-width="{bar_w}" '
           f'stroke-linecap="round"/>')
    node = f'<circle cx="{cx}" cy="{ay}" r="{r}" fill="{GREEN}"/>'
    return legs + bar + node


def app_svg(variant, small=False):
    defs = (f'<linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{GRAPHITE[0]}"/>'
            f'<stop offset="1" stop-color="{GRAPHITE[1]}"/></linearGradient>')
    head = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">'
    if variant == "macos":  # flat full bleed, no alpha: macOS masks it
        return (f'{head}<defs>{defs}</defs><rect width="1024" height="1024" fill="url(#g)"/>'
                f'{scaled(route(small))}</svg>\n')
    defs += ('<filter id="sh" x="-10%" y="-10%" width="120%" height="125%"><feGaussianBlur in="SourceAlpha" '
             'stdDeviation="16"/><feOffset dy="14"/><feComponentTransfer><feFuncA type="linear" slope="0.38"/>'
             '</feComponentTransfer></filter>'
             '<linearGradient id="h" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" '
             'stop-opacity=".22"/><stop offset=".45" stop-color="#fff" stop-opacity="0"/></linearGradient>'
             f'<clipPath id="c"><path d="{body()}"/></clipPath>')
    return (f'{head}<defs>{defs}</defs><path d="{body()}" fill="#000" filter="url(#sh)"/>'
            f'<path d="{body()}" fill="url(#g)"/><path d="{body()}" fill="none" stroke="url(#h)" '
            f'stroke-width="10" clip-path="url(#c)"/>{route(small)}</svg>\n')


def scaled(inner):
    """The full-bleed square has no inset, so the mark is scaled up about the centre to keep
    the same share of the visible icon (macOS crops it to its own squircle)."""
    return f'<g transform="translate(512 512) scale(1.12) translate(-512 -512)">{inner}</g>'


# ---- tray glyphs: 36 grid, drawn at 18 pt ----
BADGE = "#ff9f0a"
NEEDS_GLYPH = "#7a7a80"  # a pre-coloured image cannot follow the bar, so the glyph is a mid grey
DOT = (29.6, 7.4)


def tray_svg(state):
    ink = NEEDS_GLYPH if state == "needs" else "#000000"
    node = (18, 8.6)
    shape = (f'<g fill="none" stroke="{ink}" stroke-width="3.4" stroke-linecap="round">'
             f'<path d="M7 31L18 9M29 31L18 9" mask="url(#ring)"/><path d="M11.4 22.2H24.6"/></g>'
             f'<circle cx="{node[0]}" cy="{node[1]}" r="5" fill="{ink}"/>')
    masks = (f'<mask id="ring"><rect width="36" height="36" fill="#fff"/>'
             f'<circle cx="{node[0]}" cy="{node[1]}" r="6.4" fill="#000"/></mask>')
    if state == "idle":
        extra = ""
    else:
        masks += (f'<mask id="cut"><rect width="36" height="36" fill="#fff"/>'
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


def main():
    write("source.svg", app_svg("plate"))
    write("source-small.svg", app_svg("plate", small=True))
    write("source-macos.svg", app_svg("macos"))
    write("source-macos-small.svg", app_svg("macos", small=True))
    names = {"idle": "idle-template", "live": "live", "needs": "needs"}
    for st, n in names.items():
        write(f"tray/src/{n}.svg", tray_svg(st))
        png(f"tray/src/{n}.svg", f"tray/{n}.png", 44)

    # plate PNGs: sizes up to 44 px come from the heavier small drawing
    def plate(out, px):
        png("source-small.svg" if px <= 44 else "source.svg", out, px)

    plate("source-1024.png", 1024)
    png("source-macos.svg", "source-macos-1024.png", 1024)
    for out, px in [("icon.png", 512), ("128x128.png", 128), ("128x128@2x.png", 256), ("64x64.png", 64),
                    ("32x32.png", 32), ("StoreLogo.png", 50)] + \
                   [(f"Square{n}x{n}Logo.png", n) for n in (30, 44, 71, 89, 107, 142, 150, 284, 310)]:
        plate(out, px)
    # the full-bleed square has no alpha, as before
    subprocess.run(["magick", os.path.join(HERE, "source-macos-1024.png"), "-background", GRAPHITE[1],
                    "-alpha", "remove", "-alpha", "off", os.path.join(HERE, "source-macos-1024.png")], check=True)

    # icon.icns from the full-bleed drawing, through a real .iconset
    with tempfile.TemporaryDirectory() as tmp:
        iset = os.path.join(tmp, "icon.iconset")
        os.mkdir(iset)
        for base in (16, 32, 128, 256, 512):
            for scale, suffix in ((1, ""), (2, "@2x")):
                px = base * scale
                svg = "source-macos-small.svg" if px <= 44 else "source-macos.svg"
                out = os.path.join(iset, f"icon_{base}x{base}{suffix}.png")
                subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px), os.path.join(HERE, svg), "-o", out], check=True)
                subprocess.run(["magick", out, "-background", GRAPHITE[1], "-alpha", "remove", "-alpha", "off", out], check=True)
        subprocess.run(["iconutil", "-c", "icns", iset, "-o", os.path.join(HERE, "icon.icns")], check=True)
        # icon.ico: 32, 16, 24, 48, 64, 256 (same members and order as before), plate drawing
        ico = []
        for px in (32, 16, 24, 48, 64, 256):
            p = os.path.join(tmp, f"{px}.png")
            subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px),
                            os.path.join(HERE, "source-small.svg" if px <= 44 else "source.svg"), "-o", p], check=True)
            ico.append(p)
        write_ico(ico, os.path.join(HERE, "icon.ico"))

    # the web favicon is the 128 px app icon
    shutil.copyfile(os.path.join(HERE, "128x128.png"), os.path.join(HERE, "../../../web/public/app-icon.png"))


if __name__ == "__main__":
    main()
