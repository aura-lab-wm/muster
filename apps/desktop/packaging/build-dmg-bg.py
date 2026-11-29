#!/usr/bin/env python3
"""Generate flagship Retina-ready macOS DMG background artwork for Muster.

Outputs:
  - dmg-bg.png    (660x420, @1x, 72 DPI)
  - dmg-bg@2x.png (1320x840, @2x, 144 DPI)

Renderer order:
  1. rsvg-convert (librsvg)
  2. magick (ImageMagick)
  3. PIL / Pillow software fallback
"""
from __future__ import annotations

import argparse
import math
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

WIDTH = 660
HEIGHT = 420

LEFT_SLOT = (185, 210)
RIGHT_SLOT = (475, 210)
ARROW_CENTER = (330, 210)

BG_HEX = "#0c0d10"
SURFACE_HEX = "#12141a"
LINE_HEX = "#232833"
INK_PRIMARY = "#f3f4f6"
INK_SECONDARY = "#9ca3af"
INK_MUTED = "#6c7486"
MINT_HEX = "#75ccb1"
EMERALD_HEX = "#34d399"


def load_official_mark_inner(repo_root: Path) -> str | None:
    """Extract inner SVG layers from web/src/assets/muster-mark-on-chrome.svg (884x763)."""
    mark_path = repo_root / "web" / "src" / "assets" / "muster-mark-on-chrome.svg"
    if not mark_path.is_file():
        return None
    raw = mark_path.read_text(encoding="utf-8")
    match = re.search(r"<svg[^>]*>([\s\S]*?)</svg>", raw)
    return match.group(1).strip() if match else None


def build_svg(mark_inner: str | None) -> str:
    """Build the 660x420 vector DMG background scene."""
    font_ui = "Geist, Inter, 'Helvetica Neue', Helvetica, Arial, sans-serif"
    font_mono = "'Geist Mono', 'SF Mono', Menlo, Monaco, monospace"

    # Subtle dot matrix across the background, masked softly toward the center
    dots: list[str] = []
    for gx in range(44, WIDTH - 36, 24):
        for gy in range(38, HEIGHT - 32, 24):
            dots.append(f'<circle cx="{gx}" cy="{gy}" r="0.85" fill="#ffffff"/>')
    dots_svg = "\n      ".join(dots)

    # Official AURA Lab geometric mark centered above "Install Muster"
    if mark_inner:
        mark_h = 28.0
        scale = mark_h / 763.0
        mark_w = 884.0 * scale
        tx = WIDTH / 2.0 - mark_w / 2.0
        ty = 35.0
        mark_svg = (
            f'<circle cx="{WIDTH / 2:.1f}" cy="{ty + mark_h / 2:.1f}" r="26" fill="url(#mark_glow)"/>'
            f'<g transform="translate({tx:.2f} {ty:.2f}) scale({scale:.6f})" opacity="0.98">'
            f"{mark_inner}</g>"
        )
    else:
        mark_svg = (
            '<g transform="translate(317 36)">'
            '<circle cx="13" cy="13" r="11" fill="none" stroke="#75ccb1" stroke-width="1.6"/>'
            '<circle cx="13" cy="13" r="4" fill="#34d399"/>'
            "</g>"
        )

    lx, ly = LEFT_SLOT
    rx, ry = RIGHT_SLOT
    bay_w, bay_h = 138, 138
    bay_rx = 28
    lx0, ly0 = lx - bay_w / 2, ly - bay_h / 2
    rx0, ry0 = rx - bay_w / 2, ry - bay_h / 2

    # Crisp minimalist horizontal arrow capsule centered between (185, 210) and (475, 210)
    ax, ay = ARROW_CENTER
    arrow_x1 = ax - 18
    arrow_x2 = ax + 16
    tip_x = ax + 18

    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {HEIGHT}" width="{WIDTH}" height="{HEIGHT}">
  <defs>
    <!-- Deep Neutral Graphite field + subtle vignette -->
    <radialGradient id="vignette" cx="50%" cy="42%" r="72%">
      <stop offset="0%" stop-color="#13161d" stop-opacity="0.55"/>
      <stop offset="58%" stop-color="{BG_HEX}" stop-opacity="0.85"/>
      <stop offset="100%" stop-color="#07080b" stop-opacity="1"/>
    </radialGradient>

    <!-- Upper Muster Studio obsidian-emerald ambient bloom -->
    <radialGradient id="top_bloom" cx="50%" cy="12%" r="58%">
      <stop offset="0%" stop-color="{MINT_HEX}" stop-opacity="0.12"/>
      <stop offset="42%" stop-color="#14221c" stop-opacity="0.18"/>
      <stop offset="100%" stop-color="{BG_HEX}" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="mark_glow" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="{MINT_HEX}" stop-opacity="0.20"/>
      <stop offset="100%" stop-color="{MINT_HEX}" stop-opacity="0"/>
    </radialGradient>

    <!-- Slot ambient glows -->
    <radialGradient id="left_glow" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="{MINT_HEX}" stop-opacity="0.16"/>
      <stop offset="55%" stop-color="{EMERALD_HEX}" stop-opacity="0.045"/>
      <stop offset="100%" stop-color="{BG_HEX}" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="right_glow" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.055"/>
      <stop offset="60%" stop-color="#9ca3af" stop-opacity="0.015"/>
      <stop offset="100%" stop-color="{BG_HEX}" stop-opacity="0"/>
    </radialGradient>

    <!-- Dot matrix fade mask -->
    <radialGradient id="dot_fade" cx="50%" cy="48%" r="54%">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.065"/>
      <stop offset="65%" stop-color="#ffffff" stop-opacity="0.028"/>
      <stop offset="100%" stop-color="#ffffff" stop-opacity="0"/>
    </radialGradient>
    <mask id="dots_mask">
      <rect width="{WIDTH}" height="{HEIGHT}" fill="url(#dot_fade)"/>
    </mask>

    <!-- Delicate outer hairline framing -->
    <linearGradient id="outer_frame" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.10"/>
      <stop offset="35%" stop-color="#ffffff" stop-opacity="0.045"/>
      <stop offset="100%" stop-color="#ffffff" stop-opacity="0.025"/>
    </linearGradient>
    <!-- userSpaceOnUse is required for horizontal 0-height SVG lines in librsvg -->
    <linearGradient id="top_sheen" gradientUnits="userSpaceOnUse" x1="150" y1="16.5" x2="510" y2="16.5">
      <stop offset="0%" stop-color="{MINT_HEX}" stop-opacity="0"/>
      <stop offset="50%" stop-color="{MINT_HEX}" stop-opacity="0.38"/>
      <stop offset="100%" stop-color="{MINT_HEX}" stop-opacity="0"/>
    </linearGradient>

    <!-- Slot bay rim gradients -->
    <linearGradient id="bay_left_rim" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="{MINT_HEX}" stop-opacity="0.28"/>
      <stop offset="50%" stop-color="#2c3342" stop-opacity="0.55"/>
      <stop offset="100%" stop-color="#1b1f29" stop-opacity="0.60"/>
    </linearGradient>
    <linearGradient id="bay_right_rim" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.11"/>
      <stop offset="55%" stop-color="#262b36" stop-opacity="0.65"/>
      <stop offset="100%" stop-color="#1a1d26" stop-opacity="0.55"/>
    </linearGradient>

    <!-- Arrow shaft & guide gradients (userSpaceOnUse for horizontal line compatibility) -->
    <linearGradient id="arrow_grad" gradientUnits="userSpaceOnUse" x1="{arrow_x1}" y1="{ay}" x2="{arrow_x2}" y2="{ay}">
      <stop offset="0%" stop-color="#7c879b" stop-opacity="0.45"/>
      <stop offset="55%" stop-color="{MINT_HEX}" stop-opacity="0.90"/>
      <stop offset="100%" stop-color="{EMERALD_HEX}" stop-opacity="1"/>
    </linearGradient>
    <linearGradient id="divider_fade" gradientUnits="userSpaceOnUse" x1="64" y1="356" x2="{WIDTH - 64}" y2="356">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0"/>
      <stop offset="22%" stop-color="#ffffff" stop-opacity="0.07"/>
      <stop offset="50%" stop-color="{MINT_HEX}" stop-opacity="0.16"/>
      <stop offset="78%" stop-color="#ffffff" stop-opacity="0.07"/>
      <stop offset="100%" stop-color="#ffffff" stop-opacity="0"/>
    </linearGradient>
  </defs>

  <!-- Canvas base -->
  <rect width="{WIDTH}" height="{HEIGHT}" fill="{BG_HEX}"/>
  <rect width="{WIDTH}" height="{HEIGHT}" fill="url(#vignette)"/>
  <rect width="{WIDTH}" height="{HEIGHT}" fill="url(#top_bloom)"/>

  <!-- Subtle instrument dot grid -->
  <g mask="url(#dots_mask)">
    {dots_svg}
  </g>

  <!-- Delicate outer hairline framing -->
  <rect x="16.5" y="16.5" width="{WIDTH - 33}" height="{HEIGHT - 33}" rx="14"
        fill="none" stroke="url(#outer_frame)" stroke-width="1"/>
  <line x1="150" y1="16.5" x2="510" y2="16.5" stroke="url(#top_sheen)" stroke-width="1"/>

  <!-- Official AURA Lab branding header -->
  {mark_svg}
  <text x="{WIDTH / 2:.0f}" y="89" text-anchor="middle"
        font-family="{font_ui}" font-size="21" font-weight="600" letter-spacing="-0.4"
        fill="{INK_PRIMARY}">Install Muster</text>
  <text x="{WIDTH / 2:.0f}" y="111" text-anchor="middle"
        font-family="{font_ui}" font-size="12.5" font-weight="400" letter-spacing="0.15"
        fill="{INK_SECONDARY}">Drag Muster to Applications</text>

  <!-- Left icon slot bay centered at ({lx}, {ly}) -->
  <circle cx="{lx}" cy="{ly}" r="108" fill="url(#left_glow)"/>
  <rect x="{lx0:.1f}" y="{ly0:.1f}" width="{bay_w}" height="{bay_h}" rx="{bay_rx}"
        fill="{SURFACE_HEX}" fill-opacity="0.72" stroke="url(#bay_left_rim)" stroke-width="1"/>
  <circle cx="{lx}" cy="{ly}" r="50" fill="none" stroke="{MINT_HEX}" stroke-opacity="0.09"
          stroke-width="1" stroke-dasharray="2 4"/>

  <!-- Right Applications icon slot bay centered at ({rx}, {ry}) -->
  <circle cx="{rx}" cy="{ry}" r="102" fill="url(#right_glow)"/>
  <rect x="{rx0:.1f}" y="{ry0:.1f}" width="{bay_w}" height="{bay_h}" rx="{bay_rx}"
        fill="{SURFACE_HEX}" fill-opacity="0.58" stroke="url(#bay_right_rim)" stroke-width="1"/>
  <circle cx="{rx}" cy="{ry}" r="50" fill="none" stroke="#ffffff" stroke-opacity="0.045"
          stroke-width="1" stroke-dasharray="2 4"/>

  <!-- Subtle connector guide hairlines -->
  <line x1="{lx0 + bay_w + 10:.1f}" y1="{ay}" x2="{ax - 44}" y2="{ay}"
        stroke="#ffffff" stroke-opacity="0.09" stroke-width="1" stroke-dasharray="2 3"/>
  <line x1="{ax + 44}" y1="{ay}" x2="{rx0 - 10:.1f}" y2="{ay}"
        stroke="#ffffff" stroke-opacity="0.09" stroke-width="1" stroke-dasharray="2 3"/>

  <!-- Crisp minimalist horizontal arrow pill centered at ({ax}, {ay}) -->
  <rect x="{ax - 38}" y="{ay - 17}" width="76" height="34" rx="17"
        fill="#13161d" fill-opacity="0.92" stroke="{LINE_HEX}" stroke-width="1"/>
  <line x1="{arrow_x1}" y1="{ay}" x2="{arrow_x2}" y2="{ay}"
        stroke="url(#arrow_grad)" stroke-width="2" stroke-linecap="round"/>
  <path d="M {ax + 10} {ay - 5.5} L {tip_x} {ay} L {ax + 10} {ay + 5.5}"
        fill="none" stroke="{EMERALD_HEX}" stroke-width="2"
        stroke-linecap="round" stroke-linejoin="round"/>

  <!-- Quiet Studio footer hairline -->
  <line x1="64" y1="356" x2="{WIDTH - 64}" y2="356" stroke="url(#divider_fade)" stroke-width="1"/>
  <text x="{WIDTH / 2:.0f}" y="379" text-anchor="middle"
        font-family="{font_mono}" font-size="10" font-weight="500" letter-spacing="1.6"
        fill="{INK_MUTED}">AURA LAB  ·  MACOS DESKTOP</text>
</svg>
"""


def set_png_dpi(path: Path, dpi: int) -> None:
    """Stamp explicit PNG DPI metadata so macOS treats @1x (72) and @2x (144) cleanly."""
    try:
        from PIL import Image  # type: ignore

        with Image.open(path) as img:
            img.save(path, format="PNG", dpi=(dpi, dpi), optimize=True)
    except Exception:
        pass


def render_with_rsvg(svg_path: Path, out_path: Path, w: int, h: int) -> bool:
    rsvg = shutil.which("rsvg-convert")
    if not rsvg:
        return False
    subprocess.run([rsvg, "-w", str(w), "-h", str(h), str(svg_path), "-o", str(out_path)], check=True)
    return True


def render_with_magick(svg_path: Path, out_path: Path, w: int, h: int) -> bool:
    magick = shutil.which("magick")
    if not magick:
        return False
    subprocess.run(
        [magick, "-background", BG_HEX, "-density", "288", str(svg_path), "-resize", f"{w}x{h}!", str(out_path)],
        check=True,
    )
    return True


def render_with_pil_fallback(out_path: Path, scale: int) -> None:
    """Pure-Pillow fallback when neither rsvg-convert nor magick is installed."""
    from PIL import Image, ImageDraw, ImageFont  # type: ignore

    w, h = WIDTH * scale, HEIGHT * scale
    img = Image.new("RGB", (w, h), (12, 13, 16))
    draw = ImageDraw.Draw(img, "RGBA")

    # Subtle radial bloom + slot glows
    for cy_frac, max_r, rgb, peak_a in [
        (0.14, 340 * scale, (117, 204, 177), 24),
        (0.50, 120 * scale, (117, 204, 177), 20),
    ]:
        cx = (WIDTH // 2) * scale if cy_frac < 0.2 else LEFT_SLOT[0] * scale
        cy = int(h * cy_frac) if cy_frac < 0.2 else LEFT_SLOT[1] * scale
        for step in range(max_r, 0, -4 * scale):
            t = 1.0 - step / max_r
            a = int(peak_a * (t * t))
            if a > 0:
                draw.ellipse((cx - step, cy - step, cx + step, cy + step), fill=(*rgb, a))

    # Outer hairline frame
    m = 16 * scale
    draw.rounded_rectangle((m, m, w - m, h - m), radius=14 * scale, outline=(255, 255, 255, 22), width=max(1, scale))

    # Slot bays
    for (sx, sy), rim_rgba in [
        (LEFT_SLOT, (117, 204, 177, 56)),
        (RIGHT_SLOT, (255, 255, 255, 26)),
    ]:
        half = 69 * scale
        draw.rounded_rectangle(
            (sx * scale - half, sy * scale - half, sx * scale + half, sy * scale + half),
            radius=28 * scale,
            fill=(18, 20, 26, 185),
            outline=rim_rgba,
            width=max(1, scale),
        )

    # Minimalist horizontal arrow pill
    ax, ay = ARROW_CENTER[0] * scale, ARROW_CENTER[1] * scale
    draw.rounded_rectangle(
        (ax - 38 * scale, ay - 17 * scale, ax + 38 * scale, ay + 17 * scale),
        radius=17 * scale,
        fill=(19, 22, 29, 235),
        outline=(35, 40, 51, 255),
        width=max(1, scale),
    )
    sw = max(2, int(round(1.8 * scale)))
    draw.line((ax - 21 * scale, ay, ax + 19 * scale, ay), fill=(117, 204, 177, 240), width=sw)
    draw.line(
        [(ax + 12 * scale, ay - 6 * scale), (ax + 20 * scale, ay), (ax + 12 * scale, ay + 6 * scale)],
        fill=(52, 211, 153, 255),
        width=sw,
    )

    def load_font(size: int) -> ImageFont.ImageFont | ImageFont.FreeTypeFont:
        for candidate in [
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/HelveticaNeue.ttc",
            "/Library/Fonts/Arial.ttf",
        ]:
            if os.path.exists(candidate):
                try:
                    return ImageFont.truetype(candidate, size)
                except Exception:
                    pass
        return ImageFont.load_default()

    title_font = load_font(21 * scale)
    sub_font = load_font(12 * scale)
    draw.text((w // 2, 78 * scale), "Install Muster", fill=(243, 244, 246, 255), font=title_font, anchor="mm")
    draw.text((w // 2, 105 * scale), "Drag Muster to Applications", fill=(156, 163, 175, 255), font=sub_font, anchor="mm")

    # Subtle mark dot cluster
    for angle_deg in range(0, 360, 60):
        rad = math.radians(angle_deg)
        px = w // 2 + int(math.cos(rad) * 8 * scale)
        py = 46 * scale + int(math.sin(rad) * 8 * scale)
        draw.ellipse((px - 2 * scale, py - 2 * scale, px + 2 * scale, py + 2 * scale), fill=(117, 204, 177, 220))

    img.save(out_path, format="PNG", optimize=True)


def generate(out_dir: Path) -> tuple[Path, Path]:
    out_dir.mkdir(parents=True, exist_ok=True)
    repo_root = Path(__file__).resolve().parents[3]
    svg_text = build_svg(load_official_mark_inner(repo_root))

    out_1x = out_dir / "dmg-bg.png"
    out_2x = out_dir / "dmg-bg@2x.png"

    with tempfile.TemporaryDirectory() as tmp:
        svg_path = Path(tmp) / "dmg-bg.svg"
        svg_path.write_text(svg_text, encoding="utf-8")

        for out_path, scale, dpi in [(out_1x, 1, 72), (out_2x, 2, 144)]:
            tw, th = WIDTH * scale, HEIGHT * scale
            if not render_with_rsvg(svg_path, out_path, tw, th):
                if not render_with_magick(svg_path, out_path, tw, th):
                    render_with_pil_fallback(out_path, scale)
            set_png_dpi(out_path, dpi)

    return out_1x, out_2x


def main() -> int:
    parser = argparse.ArgumentParser(description="Build Muster Retina macOS DMG background PNGs.")
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=Path(__file__).resolve().parent,
        help="Output directory for dmg-bg.png and dmg-bg@2x.png (default: script directory).",
    )
    args = parser.parse_args()
    out_1x, out_2x = generate(args.out_dir.resolve())
    print(f"Generated DMG background @1x: {out_1x}")
    print(f"Generated DMG background @2x: {out_2x}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
