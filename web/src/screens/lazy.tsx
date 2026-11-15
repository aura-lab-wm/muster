// The heavy screens load as their own chunks, so the first paint carries only Sessions and Start. Once the
// browser is idle they are all fetched, so a switch finds the code already there and never waits on the network.
import { Component, lazy, Suspense, type ComponentType, type LazyExoticComponent } from "react";

const loaders = {
  routes: () => import("./Routes").then((m) => ({ default: m.RoutesScreen })),
  fleet: () => import("./Fleet").then((m) => ({ default: m.FleetScreen })),
  money: () => import("./Money").then((m) => ({ default: m.MoneyScreen })),
  doctor: () => import("./Doctor").then((m) => ({ default: m.DoctorScreen })),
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
const screens = Object.fromEntries(Object.entries(loaders).map(([k, l]) => [k, retryable(l)])) as Record<LazyName, ReturnType<typeof retryable>>;

interface BoundaryState { failed: boolean; attempt: number }

/**
 * Around a lazy screen: when its chunk fails to download, the top bar and navigation stay, the screen says so and
 * offers Retry. Without it the rejected import would unmount the whole app.
 */
export class ScreenBoundary extends Component<{ name: LazyName }, BoundaryState> {
  state: BoundaryState = { failed: false, attempt: 0 };
  static getDerivedStateFromError(): Partial<BoundaryState> { return { failed: true }; }
  retry = () => { screens[this.props.name].retry(); this.setState((s) => ({ failed: false, attempt: s.attempt + 1 })); };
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
    const Screen = screens[this.props.name].get();
    return <Suspense fallback={null}><Screen key={this.state.attempt} /></Suspense>;
  }
}

/** A heavy screen by name, with its loading and failure handled. A new name starts with a clean boundary. */
export const LazyScreen = ({ name }: { name: LazyName }) => <ScreenBoundary key={name} name={name} />;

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
