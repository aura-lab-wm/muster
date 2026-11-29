// The "Context" button on the session screen. In the desktop app it asks the shell for the second window by its exact
// path (like /desktop/open); in a browser it opens a named popup window, so a second press focuses the same one.
import type { ShellKind } from "./menubar";
import { isCanonicalUuid } from "./menubar";

export interface Opener { assign: (href: string) => void; open: (url: string, name: string, features: string) => unknown }

export const contextOpener = (kind: ShellKind, w: Opener) => (session: string): void => {
  if (kind === "desktop" && isCanonicalUuid(session)) { w.assign(`/desktop/context?session=${session}`); return; }
  w.open(`/#/context/${encodeURIComponent(session)}`, `muster-context-${session}`, "popup,width=1280,height=860");
};

/** The real window. */
export const openContext = (kind: ShellKind) => (session: string): void =>
  contextOpener(kind, { assign: (h) => window.location.assign(h), open: (u, n, f) => window.open(u, n, f) })(session);
