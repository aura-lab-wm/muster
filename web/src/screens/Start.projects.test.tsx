import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../api/client";
import type { AgentInfo, Bootstrap, Route, SavedProject } from "../api/types";
import { useStartFolder } from "../state/folder";
import { createAppStore, StoreContext } from "../state/store";

const mockApi = vi.hoisted(() => ({
  addProject: vi.fn<(path: string, name?: string) => Promise<{ project: SavedProject; projects: SavedProject[] }>>(),
  removeProject: vi.fn<(path: string) => Promise<{ removed: boolean; projects: SavedProject[] }>>(),
  projects: vi.fn<() => Promise<{ projects: SavedProject[] }>>(),
  createSession: vi.fn(),
  prompt: vi.fn(),
}));

const mockRoute: Route = {
  id: "claude-sonnet-4-5",
  label: "Sonnet 4.5",
  model: "Sonnet 4.5",
  where: "Anthropic plan",
  group: "Anthropic",
  billing: "plan",
  price: null,
  plan_use: "5h 4% · week 6%",
  context: 200_000,
  health: "ok",
  note: "",
};

vi.mock("../api/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../api/client")>();
  return {
    ...actual,
    api: {
      ...actual.api,
      addProject: (path: string, name?: string) => mockApi.addProject(path, name),
      removeProject: (path: string) => mockApi.removeProject(path),
      projects: () => mockApi.projects(),
      createSession: mockApi.createSession,
      prompt: mockApi.prompt,
    },
  };
});

vi.mock("../api/queries", () => ({
  useDoctor: () => ({
    data: { agents: [{ name: "claude", start_allowed: true }] },
    error: null,
  }),
}));

vi.mock("../state/routes", () => ({
  routesBuild: () => null,
  useBuildRoutes: () => undefined,
  useRouteDocs: () => ({
    claude: { agent: "claude", routes: [mockRoute] },
  }),
}));

import { matchProject, StartScreen } from "./Start";

// Minimal host DOM for React 18 createRoot in Vitest's node environment (no jsdom dependency).
class FakeNode {
  nodeType: number;
  nodeName: string;
  tagName: string;
  namespaceURI = "http://www.w3.org/1999/xhtml";
  ownerDocument: FakeDocument | null = null;
  parentNode: FakeNode | null = null;
  childNodes: FakeNode[] = [];
  style: Record<string, unknown> = {};
  attrs = new Map<string, string>();
  value = "";
  checked = false;
  disabled = false;
  nodeValue: string | null = null;

  constructor(tag: string, nodeType = 1) {
    this.nodeType = nodeType;
    this.nodeName = tag.toUpperCase();
    this.tagName = this.nodeName;
  }

  get children(): FakeNode[] {
    return this.childNodes.filter((c) => c.nodeType === 1);
  }

  get textContent(): string {
    if (this.nodeType === 3) return this.nodeValue ?? "";
    return this.childNodes.map((c) => c.textContent).join("");
  }

  set textContent(v: string) {
    this.childNodes = [];
    if (v) {
      const t = new FakeNode("#text", 3);
      t.nodeValue = v;
      t.ownerDocument = this.ownerDocument;
      t.parentNode = this;
      this.childNodes.push(t);
    }
  }

  setAttribute(k: string, v: string): void {
    this.attrs.set(k, String(v));
    if (k === "value") this.value = String(v);
    if (k === "disabled") this.disabled = true;
  }

  setAttributeNS(_ns: string | null, k: string, v: string): void {
    this.setAttribute(k, v);
  }

  getAttribute(k: string): string | null {
    return this.attrs.get(k) ?? null;
  }

  removeAttribute(k: string): void {
    this.attrs.delete(k);
    if (k === "disabled") this.disabled = false;
  }

  appendChild<T extends FakeNode>(child: T): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }

  insertBefore<T extends FakeNode>(child: T, ref: FakeNode | null): T {
    if (!ref) return this.appendChild(child);
    if (child.parentNode) child.parentNode.removeChild(child);
    const ix = this.childNodes.indexOf(ref);
    child.parentNode = this;
    if (ix < 0) this.childNodes.push(child);
    else this.childNodes.splice(ix, 0, child);
    return child;
  }

  removeChild<T extends FakeNode>(child: T): T {
    const ix = this.childNodes.indexOf(child);
    if (ix >= 0) this.childNodes.splice(ix, 1);
    child.parentNode = null;
    return child;
  }

  contains(other: FakeNode | null): boolean {
    for (let cur = other; cur; cur = cur.parentNode) if (cur === this) return true;
    return false;
  }

  focus(): void {
    if (this.ownerDocument) this.ownerDocument.activeElement = this;
  }

  addEventListener(): void {}
  removeEventListener(): void {}

  findAll(pred: (n: FakeNode) => boolean): FakeNode[] {
    const out: FakeNode[] = [];
    const walk = (n: FakeNode) => {
      if (n.nodeType === 1 && pred(n)) out.push(n);
      for (const c of n.childNodes) walk(c);
    };
    walk(this);
    return out;
  }

  find(pred: (n: FakeNode) => boolean): FakeNode | undefined {
    return this.findAll(pred)[0];
  }
}

class FakeDocument extends FakeNode {
  documentElement: FakeNode;
  body: FakeNode;
  activeElement: FakeNode | null = null;
  visibilityState = "visible";

  constructor() {
    super("DOCUMENT", 9);
    this.ownerDocument = this;
    this.documentElement = this.createElement("html");
    this.body = this.createElement("body");
    this.documentElement.appendChild(this.body);
    this.appendChild(this.documentElement);
  }

  createElement(tag: string): FakeNode {
    const el = new FakeNode(tag, 1);
    el.ownerDocument = this;
    return el;
  }

  createElementNS(ns: string, tag: string): FakeNode {
    const el = this.createElement(tag);
    el.namespaceURI = ns;
    return el;
  }

  createTextNode(text: string): FakeNode {
    const t = new FakeNode("#text", 3);
    t.nodeValue = String(text);
    t.ownerDocument = this;
    return t;
  }
}

type ReactProps = {
  onClick?: (e: { preventDefault: () => void; stopPropagation: () => void }) => void;
  onChange?: (e: { target: { value: string }; currentTarget: { value: string } }) => void;
  onKeyDown?: (e: { key: string; shiftKey?: boolean; preventDefault: () => void; stopPropagation: () => void }) => void;
  value?: string;
  disabled?: boolean;
};

function propsOf(el: FakeNode): ReactProps {
  const entry = Object.entries(el).find(([k]) => k.startsWith("__reactProps$"));
  return (entry?.[1] ?? {}) as ReactProps;
}

const settle = async () => {
  await act(async () => {
    for (let i = 0; i < 6; i++) await new Promise<void>((r) => setTimeout(r, 0));
  });
};

async function click(el: FakeNode | undefined): Promise<void> {
  if (!el) throw new Error("Expected element to click, got undefined");
  const p = propsOf(el);
  await act(async () => {
    p.onClick?.({ preventDefault: () => undefined, stopPropagation: () => undefined });
  });
  await settle();
}

async function typeInto(el: FakeNode | undefined, value: string): Promise<void> {
  if (!el) throw new Error("Expected input element, got undefined");
  const p = propsOf(el);
  await act(async () => {
    el.value = value;
    p.onChange?.({ target: { value }, currentTarget: { value } });
  });
  await settle();
}

const claudeAgent: AgentInfo = {
  name: "claude",
  display: "Claude Code",
  version: "2.1.0",
  driver: "claude",
  installed: true,
  builds: [{ name: "default", description: "Stock build" }],
  patch: null,
};

const baseBoot = (projects: SavedProject[] = []): Bootstrap => ({
  version: "0.2.0",
  platform: "macos",
  port: 3108,
  home: "/Users/me/.muster",
  cwd_default: "/Users/me/Projects/other-recent",
  default_folder: "/Users/me/Projects/muster",
  theme: "system",
  projects,
});

describe("StartScreen saved projects & Add project UI", () => {
  const g = globalThis as Record<string, unknown>;
  let doc: FakeDocument;
  let container: FakeNode;
  let root: Root | null = null;

  beforeEach(() => {
    mockApi.addProject.mockReset();
    mockApi.removeProject.mockReset();
    mockApi.projects.mockReset();
    doc = new FakeDocument();
    container = doc.createElement("div");
    doc.body.appendChild(container);
    g.IS_REACT_ACT_ENVIRONMENT = true;
    g.document = doc;
    g.window = {
      event: undefined,
      HTMLIFrameElement: class {},
      document: doc,
      location: { hash: "/start" },
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
    };
  });

  afterEach(async () => {
    if (root) {
      await act(async () => {
        root?.unmount();
      });
      root = null;
    }
    delete g.window;
    delete g.document;
  });

  const mountStart = async (initialProjects: SavedProject[]) => {
    const toasts: string[] = [];
    let latestFolder: string | null = null;
    const FolderProbe = () => {
      latestFolder = useStartFolder();
      return null;
    };
    const store = createAppStore({
      boot: baseBoot(initialProjects),
      conn: true,
      sessions: [],
      logs: {},
      hist: {},
      agents: [claudeAgent],
      agentsError: null,
      money: null,
      accounts: null,
      projects: initialProjects,
      toast: null,
      say: (msg: string) => toasts.push(msg),
      refreshMoney: () => undefined,
      select: () => undefined,
    });
    root = createRoot(container as unknown as Element);
    await act(async () => {
      root!.render(
        createElement(StoreContext, {
          store,
          children: [createElement(StartScreen, { key: "start" }), createElement(FolderProbe, { key: "probe" })],
        }),
      );
    });
    await settle();
    return { store, toasts, folder: () => latestFolder };
  };

  it("renders saved projects above Recent folders and displays the active project badge when cwd matches", async () => {
    const saved: SavedProject[] = [
      { path: "/Users/me/Projects/muster", name: "Muster Studio", added_at: 1700000000 },
      { path: "/Users/me/Projects/topbar", name: "Topbar", added_at: 1700000010 },
    ];
    const { folder } = await mountStart(saved);
    expect(folder()).toBe("/Users/me/Projects/muster");

    // Active project badge appears right inside the Working folder pill alongside the tilde path
    const badge = container.find((n) => n.getAttribute("data-testid") === "active-project-badge");
    expect(badge?.textContent).toBe("Muster Studio");
    const folderBtn = container.find((n) => n.tagName === "BUTTON" && n.getAttribute("aria-label") === "Working folder");
    expect(folderBtn?.textContent).toContain("~/Projects/muster");

    // Open the Working folder dropdown
    await click(folderBtn);
    const pop = container.find((n) => n.getAttribute("role") === "dialog" && n.getAttribute("aria-label") === "Working folder");
    expect(pop).toBeDefined();

    const projectsGroup = pop!.find((n) => n.getAttribute("role") === "group" && n.getAttribute("aria-label") === "Projects");
    expect(projectsGroup?.textContent).toContain("Muster Studio");
    expect(projectsGroup?.textContent).toContain("~/Projects/muster");
    expect(projectsGroup?.textContent).toContain("Topbar");
    expect(projectsGroup?.textContent).toContain("~/Projects/topbar");

    // Projects section renders above Recent folders
    const popText = pop!.textContent;
    expect(popText.indexOf("Projects (2)")).toBeGreaterThanOrEqual(0);
    expect(popText.indexOf("Projects (2)")).toBeLessThan(popText.indexOf("Recent folders"));
  });

  it("clicking a saved project updates cwd and updates the active project badge", async () => {
    const saved: SavedProject[] = [
      { path: "/Users/me/Projects/muster", name: "Muster Studio", added_at: 1700000000 },
      { path: "/Users/me/Projects/topbar", name: "Topbar", added_at: 1700000010 },
    ];
    const { folder } = await mountStart(saved);

    await click(container.find((n) => n.tagName === "BUTTON" && n.getAttribute("aria-label") === "Working folder"));
    const topbarBtn = container.find((n) => n.tagName === "BUTTON" && n.getAttribute("class") === "proj-pick" && n.textContent.includes("Topbar"));
    await click(topbarBtn);

    expect(folder()).toBe("/Users/me/Projects/topbar");
    const badge = container.find((n) => n.getAttribute("data-testid") === "active-project-badge");
    expect(badge?.textContent).toBe("Topbar");
    // Popover closes after picking a project
    expect(container.find((n) => n.getAttribute("role") === "dialog" && n.getAttribute("aria-label") === "Working folder")).toBeUndefined();
  });

  it("adds a new project via + Add project and shows inline 400 errors cleanly", async () => {
    const initial: SavedProject[] = [
      { path: "/Users/me/Projects/muster", name: "Muster Studio", added_at: 1700000000 },
    ];
    const { store, toasts, folder } = await mountStart(initial);

    // Click the prominent + Add project button in the composer bar
    const addBtn = container.find((n) => n.tagName === "BUTTON" && n.getAttribute("aria-label") === "Add project");
    expect(addBtn?.textContent).toContain("Add project");
    await click(addBtn);

    const pathInput = container.find((n) => n.getAttribute("id") === "project-path");
    const nameInput = container.find((n) => n.getAttribute("id") === "project-name");
    expect(pathInput).toBeDefined();
    expect(nameInput).toBeDefined();
    expect(propsOf(pathInput!).value).toBe("~/Projects/muster");

    // 1) Backend returns 400 (folder does not exist) -> inline alert is displayed
    mockApi.addProject.mockRejectedValueOnce(new ApiError(400, "Folder does not exist: /Users/me/missing"));
    await typeInto(pathInput, "~/missing");
    const saveBtn = () => container.find((n) => n.tagName === "BUTTON" && n.textContent === "Save project");
    await click(saveBtn());

    expect(mockApi.addProject).toHaveBeenCalledWith("/Users/me/missing", undefined);
    const alert = container.find((n) => n.getAttribute("role") === "alert" && (n.getAttribute("class") ?? "").includes("proj-err"));
    expect(alert?.textContent).toBe("Folder does not exist: /Users/me/missing");

    // 2) Valid path + optional project label -> saves, updates store & cwd, and shows toast
    const created: SavedProject = { path: "/Users/me/Projects/blackglass", name: "Blackglass Engine", added_at: 1700000099 };
    const updatedList = [...initial, created];
    mockApi.addProject.mockResolvedValueOnce({ project: created, projects: updatedList });

    await typeInto(container.find((n) => n.getAttribute("id") === "project-path"), "~/Projects/blackglass");
    await typeInto(container.find((n) => n.getAttribute("id") === "project-name"), "Blackglass Engine");
    await click(saveBtn());

    expect(mockApi.addProject).toHaveBeenLastCalledWith("/Users/me/Projects/blackglass", "Blackglass Engine");
    expect(store.get().projects).toEqual(updatedList);
    expect(folder()).toBe("/Users/me/Projects/blackglass");
    expect(toasts).toContain("Saved project Blackglass Engine");
    expect(container.find((n) => n.getAttribute("data-testid") === "active-project-badge")?.textContent).toBe("Blackglass Engine");
  });

  it("removes a saved project via the Remove project button", async () => {
    const p1: SavedProject = { path: "/Users/me/Projects/muster", name: "Muster Studio", added_at: 1700000000 };
    const p2: SavedProject = { path: "/Users/me/Projects/topbar", name: "Topbar", added_at: 1700000010 };
    const { store, toasts } = await mountStart([p1, p2]);

    mockApi.removeProject.mockResolvedValueOnce({ removed: true, projects: [p1] });

    await click(container.find((n) => n.tagName === "BUTTON" && n.getAttribute("aria-label") === "Working folder"));
    const rmBtn = container.find((n) => n.tagName === "BUTTON" && n.getAttribute("aria-label") === "Remove project Topbar");
    expect(rmBtn).toBeDefined();
    await click(rmBtn);

    expect(mockApi.removeProject).toHaveBeenCalledWith("/Users/me/Projects/topbar");
    expect(store.get().projects).toEqual([p1]);
    expect(toasts).toContain("Removed project Topbar");

    const projectsGroup = container.find((n) => n.getAttribute("role") === "group" && n.getAttribute("aria-label") === "Projects");
    expect(projectsGroup?.textContent).toContain("Muster Studio");
    expect(projectsGroup?.textContent).not.toContain("Topbar");
  });

  it("matchProject normalizes trailing slashes across saved paths and cwd", () => {
    const list: SavedProject[] = [{ path: "/Users/me/Projects/muster", name: "Muster", added_at: 1 }];
    expect(matchProject(list, "/Users/me/Projects/muster/")?.name).toBe("Muster");
    expect(matchProject(list, "/Users/me/Projects/other")).toBeNull();
  });
});
