// The heavy screens load as their own chunks, so the first paint carries only Sessions and Start. Once the
// browser is idle they are all fetched, so a switch finds the code already there and never waits on the network.
import { lazy } from "react";

const loaders = {
  routes: () => import("./Routes").then((m) => ({ default: m.RoutesScreen })),
  fleet: () => import("./Fleet").then((m) => ({ default: m.FleetScreen })),
  money: () => import("./Money").then((m) => ({ default: m.MoneyScreen })),
  doctor: () => import("./Doctor").then((m) => ({ default: m.DoctorScreen })),
};

export const RoutesScreen = lazy(loaders.routes);
export const FleetScreen = lazy(loaders.fleet);
export const MoneyScreen = lazy(loaders.money);
export const DoctorScreen = lazy(loaders.doctor);

/**
 * Fetch every lazy chunk once the first screen has painted and the browser has nothing else to do, so the
 * chunks never compete with the first load and a switch finds the code already there.
 */
export function prefetchScreens(): void {
  const run = () => { for (const load of Object.values(loaders)) void load().catch(() => undefined); };
  const w = window as Window & { requestIdleCallback?: (cb: () => void, o?: { timeout: number }) => number };
  const later = () => setTimeout(() => (w.requestIdleCallback ? w.requestIdleCallback(run, { timeout: 1500 }) : run()), 400);
  if (document.readyState === "complete") later();
  else window.addEventListener("load", later, { once: true });
}
