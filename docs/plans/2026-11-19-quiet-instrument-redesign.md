# Quiet Instrument: the AuraAI redesign

The operator asked for a complete UI redesign, a new app icon and a better menu-bar app (2026-11-19). He chose from the
concept boards in `docs/design/2026-11-19-redesign/`: `ui-directions.png` (direction 1, "Quiet Instrument", is the
base; its CSS is the `.q` block in `ui-directions.html`), `icons.png` (concept 03 "Route") and `menubar.png`.

## Decisions

- **Look:** Quiet Instrument. Graphite ink on warm paper in light mode, a graphite twin in dark mode (both themes stay,
  with the existing Appearance setting). Hairline rules instead of boxed tables, quiet surfaces, no decorative colour.
- **Signal colour:** lab green, used only for state: live, streaming, the primary action. Orange only for needs-you.
  Red only for failures and removed lines. Everything else is ink, greys and rules.
- **Type:** Geist for UI, Geist Mono for data, ids, paths, numbers and code (tabular numerals). Bundled locally through
  Fontsource like Fira Sans today (the server's CSP only allows `font-src 'self'`); Fira Sans and Menlo go away.
- **Shell:** a left rail replaces the top tabs: brand, nav (Sessions, Start, Routes, Fleet, Money, Doctor), then the
  live sessions with their state, and a footer line (local GPU reachability, plan window). A slim top bar keeps search
  (⌘K), folder, today's spend, waiting count and New session ⌘T.
- **Borrowed from "Native":** an inspector panel on the right of a session (Context, Details, Changes tabs) instead of
  separate header buttons and drawers.
- **Borrowed from "Mission Log":** a turn's step durations as bars on one shared time axis.
- **Icon:** "Route": an A whose two legs (agent, provider) meet in a green node, with a green crossbar (model).
  Menu-bar glyph: single-colour template image; live adds a dot, needs-you adds an orange badge (pre-coloured image).
- **Menu bar:** the `menubar.png` design: request first with Allow once ⌘↩ / Always ⌘⌥↩ / Reject ⌘⌫, compact live rows
  with context bar and tok/s, spend and the weekly plan meter in the header, recent sessions and recent folders when
  quiet, ⌥Space global hotkey, a macOS notification with Allow and Reject.

## Rules for every change

- Every visible surface: all screens and every shared component they render (modals, sheets, cards, charts, empty
  states, toasts, skeletons, the diff dialog, the menu-bar popover). Colours, type, radii and spacing come only from
  `web/src/styles/tokens.css`; a hardcoded value in a screen is a bug.
- Behaviour, ARIA labels, roles, `data-*` attributes and visible text that tests or `web/e2e` rely on stay as they are,
  unless a change is part of the design and the tests are updated with it.
- The reactiveness work of PR #32 (memo comparators, selector subscriptions, turn groups, containment) stays intact.
- Done means: screenshots of every screen in light and dark at desktop and phone widths, and a grep of the whole app
  for the old look's tells (Fira, Menlo, the old token values) with zero matches.
