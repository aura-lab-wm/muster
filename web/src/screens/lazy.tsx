// The heavy screens load as their own chunks, so the first paint carries only Sessions and Start. Once the
// browser is idle they are all fetched, so a switch finds the code already there and never waits on the network.
import { Component, lazy, Suspense, type ComponentType, type LazyExoticComponent } from "react";
import { ScreenSkeleton } from "../components/Skeletons";

const loaders = {
  routes: () => import("./Routes").then((m) => ({ default: m.RoutesScreen })),
  fleet: () => import("./Fleet").then((m) => ({ default: m.FleetScreen })),
  money: () => import("./Money").then((m) => ({ default: m.MoneyScreen })),
  doctor: () => import("./Doctor").then((m) => ({ default: m.DoctorScreen })),
  setup: () => import("./Setup").then((m) => ({ default: m.SetupScreen })),
};

type Loader = () => Promise<{ default: ComponentType }>;

/**
 * A lazy screen that can be tried again. React caches a rejected `lazy` promise for good, so a retry must build a
 * new `lazy` (which calls the loader, and so the network, afresh) instead of re-rendering the failed one.
 */
export function retryable(load: Loader): { get: () => LazyExoticComponent<ComponentType>; retry: () => void } {
  let C = lazy(load);
  return { get: () => C, retry: () => { C = lazy(load); } };
}

export type LazyName = keyof typeof loaders;
export const isLazyName = (x: string): x is LazyName => Object.prototype.hasOwnProperty.call(loaders, x);

/** The screens whose chunk has arrived. A screen found here renders at once, without suspending (no blank frame, no skeleton flash). */
const loaded: Partial<Record<LazyName, ComponentType>> = {};
const inflight: Partial<Record<LazyName, Promise<void>>> = {};

export const screenLoaded = (name: LazyName): boolean => !!loaded[name];

/**
 * Start fetching a screen's chunk now (the pointer is over its link, the key went down, the browser is idle). The
 * request is made once; a failure is forgotten so the next call, or the screen's own Retry, asks again.
 */
export function preloadScreen(name: string): void {
  if (!isLazyName(name) || loaded[name] || inflight[name]) return;
  inflight[name] = loaders[name]().then((m) => { loaded[name] = m.default; }).catch(() => undefined).finally(() => { delete inflight[name]; });
}
const screens = Object.fromEntries(Object.entries(loaders).map(([k, l]) => [k, retryable(l)])) as Record<LazyName, ReturnType<typeof retryable>>;

interface BoundaryState { failed: boolean; attempt: number }

/**
 * Around a lazy screen: when its chunk fails to download, the top bar and navigation stay, the screen says so and
 * offers Retry. Without it the rejected import would unmount the whole app.
 */
export class ScreenBoundary extends Component<{ name: LazyName }, BoundaryState> {
  state: BoundaryState = { failed: false, attempt: 0 };
  static getDerivedStateFromError(): Partial<BoundaryState> { return { failed: true }; }
  private chosen: ComponentType | undefined;
  retry = () => { this.chosen = undefined; delete loaded[this.props.name]; screens[this.props.name].retry(); this.setState((s) => ({ failed: false, attempt: s.attempt + 1 })); };
  render() {
    if (this.state.failed) {
      return (
        <main className="sx-empty" data-screen-error={this.props.name}>
          <div role="alert">
            <div className="h">This screen could not load</div>
            <div style={{ marginBottom: 16 }}>Its code did not download. Check the connection and try again.</div>
            <button type="button" className="btn fill lg" onClick={this.retry}>Retry</button>
          </div>
        </main>
      );
    }
    // Chosen once per mount (and per retry): a screen that began through `lazy` stays on it, so a chunk landing later
    // cannot swap the component type under it and remount a screen the reader is already using.
    this.chosen ??= loaded[this.props.name] ?? screens[this.props.name].get();
    const Screen = this.chosen;
    return <Suspense fallback={<ScreenSkeleton name={this.props.name} />}><Screen key={this.state.attempt} /></Suspense>;
  }
}

/** A heavy screen by name, with its loading and failure handled. A new name starts with a clean boundary. */
export const LazyScreen = ({ name }: { name: LazyName }) => <ScreenBoundary key={name} name={name} />;

/**
 * Fetch every lazy chunk once the first screen has painted and the browser has nothing else to do, so the
 * chunks never compete with the first load and a switch finds the code already there.
 */
export function prefetchScreens(): void {
  const run = () => { for (const name of Object.keys(loaders)) preloadScreen(name); };
  const w = window as Window & { requestIdleCallback?: (cb: () => void, o?: { timeout: number }) => number };
  const later = () => setTimeout(() => (w.requestIdleCallback ? w.requestIdleCallback(run, { timeout: 1500 }) : run()), 400);
  if (document.readyState === "complete") later();
  else window.addEventListener("load", later, { once: true });
}
