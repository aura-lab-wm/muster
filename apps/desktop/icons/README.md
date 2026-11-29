# App icons

The Route mark (two off-white legs, agent and provider, running into a green node, with a green
bar for the model) on a graphite field. Everything here is generated: run `python3 build.py` in
this folder (needs `rsvg-convert`, `magick`, `iconutil`).

- `source.svg` → `source-1024.png`: the mark on the macOS squircle (824 px body in the 1024 grid, the
  standard inset, with its shadow). Every PNG, `icon.ico` and the web favicon (`web/public/app-icon.png`
  = `128x128.png`) come from it.
- `source-small.svg`: the same drawing with heavier strokes and no gap ring around the node. Every
  output of 44 px or less is rendered from it so the mark stays solid at 16 to 44 px.
- `source-macos.svg` → `source-macos-1024.png`: the same mark full-bleed (no plate margin, no shadow, no
  alpha). `icon.icns` comes from it (rendered per size into a real `.iconset`, `source-macos-small.svg`
  for 16 and 32 px). macOS 26 masks app icons itself; an icon that draws its own rounded plate with
  transparent margins is treated as legacy and shown inside a grey frame in the Dock and Finder.
- `tray/`: the menu bar glyphs, drawn on a 36 grid (`tray/src/*.svg`, 44 px PNGs; the status item
  scales them to 18 pt). `idle-template.png` and `live.png` are template images (black on alpha, the
  menu bar tints them); `needs.png` is pre-coloured (grey glyph, orange badge `#ff9f0a`). `tray.rs`
  marks idle and live as templates and needs as not.
- The AURA Lab mark (`web/src/assets/muster-mark*.svg`) is a different thing and is not used here.
