// Test support: run a hook inside real React (react-dom's root, its effects, its state updates and re-renders) in the
// node test environment, with no DOM. The probe component renders nothing, so React needs only the few host fields
// below. Used by the tests of hooks whose bugs are in their effects (what a late answer does to what a screen shows).
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";

class FakeNode {
  nodeType = 1;
  nodeName = "DIV";
  tagName = "DIV";
  namespaceURI = "http://www.w3.org/1999/xhtml";
  ownerDocument: unknown = null;
  addEventListener(): void {}
  removeEventListener(): void {}
}

/** The few globals react-dom reads while it renders a tree with no host nodes; installed once, only where none exist. */
function installHost(): FakeNode {
  const g = globalThis as Record<string, unknown>;
  const doc = Object.assign(new FakeNode(), { nodeType: 9, nodeName: "#document", documentElement: {}, activeElement: null });
  if (g.window === undefined) g.window = { event: undefined, HTMLIFrameElement: class {}, document: doc };
  if (g.document === undefined) g.document = doc;
  g.IS_REACT_ACT_ENVIRONMENT = true;
  const container = new FakeNode();
  container.ownerDocument = doc;
  return container;
}

export interface Rendered<R> {
  /** What the hook returned on its latest render. */
  current: () => R;
  /** Let pending promises settle and React apply what they set (renders and effects included). */
  settle: () => Promise<void>;
  unmount: () => void;
}

export async function renderHook<R>(use: () => R): Promise<Rendered<R>> {
  const container = installHost();
  let last: R | undefined;
  let rendered = false;
  const Probe = () => {
    last = use();
    rendered = true;
    return null;
  };
  const root: Root = createRoot(container as unknown as Element);
  const settle = async () => {
    await act(async () => {
      for (let i = 0; i < 5; i++) await new Promise<void>((r) => setTimeout(r, 0));
    });
  };
  await act(async () => { root.render(createElement(Probe)); });
  await settle();
  if (!rendered) throw new Error("the hook did not render");
  return { current: () => last as R, settle, unmount: () => act(() => root.unmount()) };
}
