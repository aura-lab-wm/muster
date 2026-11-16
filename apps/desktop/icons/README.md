# App icons

- `source.svg` → `source-1024.png`: the dial on its own rounded plate. Every PNG, `icon.ico` and the web
  favicon (`web/public/app-icon.png` = `128x128.png`) come from it (`cargo tauri icon source-1024.png`).
- `source-macos.svg` → `source-macos-1024.png`: the same dial full-bleed (no plate margin, no shadow).
  `icon.icns` comes from it. macOS 26 masks app icons itself; an icon that draws its own rounded plate
  with transparent margins is treated as legacy and shown inside a grey frame in the Dock and Finder.
- The AURA mark inside both is byte-identical to `docs/design/brand/aura-mark-on-chrome.svg`: never
  recolour or redraw it.
- `tray/`: the menu bar glyphs (separate, see `tray/src`).
