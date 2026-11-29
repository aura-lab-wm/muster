import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from "react";
import { api } from "../api/client";
import type { AgentInfo, ProviderConnection, SetupStateDoc, UpdateStatusDoc } from "../api/types";
import { agentBrand, providerBrand } from "../brand";
import { BrandIcon } from "../components/BrandIcon";
import { Button, ErrorLine, Rich, Skeleton, SkeletonGroup } from "../components/ui";
import { ageOf, agentDisplay, driverLabel, expandTilde, tildePath, userHome } from "../format";
import { go } from "../route";
import {
  DEFAULT_APPEARANCE,
  getAppearance,
  setDensity,
  setTextSize,
  setThemeMode,
  subscribeAppearance,
  type Density,
  type TextSize,
  type ThemeMode,
} from "../state/appearance";
import { useStore } from "../state/store";
import "../styles/setup.css";

type SectionId = "accounts" | "agents" | "workspace" | "updates";

const SECTIONS: { id: SectionId; label: string }[] = [
  { id: "accounts", label: "Accounts" },
  { id: "agents", label: "Installed Agents" },
  { id: "workspace", label: "Workspace & Theme" },
  { id: "updates", label: "OTA Updates" },
];

const THEMES: { id: ThemeMode; label: string }[] = [
  { id: "system", label: "System" },
  { id: "light", label: "Light" },
  { id: "dark", label: "Dark" },
];

const DENSITIES: { id: Density; label: string }[] = [
  { id: "comfortable", label: "Comfortable" },
  { id: "compact", label: "Compact" },
];

const TEXT_SIZES: { id: TextSize; label: string }[] = [
  { id: "small", label: "Small" },
  { id: "default", label: "Default" },
  { id: "large", label: "Large" },
];

const PERMISSIONS: { id: "bypass" | "ask"; label: string }[] = [
  { id: "bypass", label: "Bypass" },
  { id: "ask", label: "Ask first" },
];

const CHANNELS: { id: "stable" | "beta"; label: string }[] = [
  { id: "stable", label: "Stable" },
  { id: "beta", label: "Beta" },
];

function stripVersionPrefix(v: string | null | undefined): string {
  return (v ?? "0.9.0").trim().replace(/^v/i, "") || "0.9.0";
}

function resolveProviderIconId(p: ProviderConnection): string {
  if (providerBrand(p.brand)) return p.brand;
  if (providerBrand(p.id)) return p.id;
  if (providerBrand(p.name)) return p.name;
  return p.brand || p.id;
}

function methodText(p: ProviderConnection): string {
  if (p.method === "oauth") return "CLI / OAuth";
  if (p.method === "api_key") return "Saved API key";
  if (p.method === "env") return p.env_var ? `Env · ${p.env_var}` : "Environment variable";
  return p.env_var || "Local credentials";
}

async function copyText(value: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(value);
      return true;
    } catch {
      /* fallback below */
    }
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = value;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

function SectionIcon({ id }: { id: SectionId }) {
  if (id === "accounts") {
    return (
      <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <circle cx="5.75" cy="9.75" r="3.25" />
        <path d="M8.1 7.4 13.5 2M11.5 4l1.75 1.75M10 5.5l1.5 1.5" />
      </svg>
    );
  }
  if (id === "agents") {
    return (
      <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <rect x="2" y="2.75" width="12" height="10.5" rx="2" />
        <path d="M4.75 6.25 7 8l-2.25 1.75M8.25 9.75h3" />
      </svg>
    );
  }
  if (id === "workspace") {
    return (
      <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M2.5 5h11M2.5 11h11" />
        <circle cx="5.5" cy="5" r="1.5" fill="var(--bg)" />
        <circle cx="10.5" cy="11" r="1.5" fill="var(--bg)" />
      </svg>
    );
  }
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M8 2.5v7.5M5.25 7.25 8 10l2.75-2.75" />
      <path d="M3 11.75v1a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1v-1" />
    </svg>
  );
}

function SegmentedRadio<T extends string>({
  label,
  options,
  value,
  disabled,
  onChange,
}: {
  label: string;
  options: { id: T; label: string }[];
  value: T;
  disabled?: boolean;
  onChange: (next: T) => void;
}) {
  const rowRef = useRef<HTMLDivElement>(null);
  const onKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const dir = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
    if (!dir || disabled) return;
    e.preventDefault();
    const idx = Math.max(0, options.findIndex((o) => o.id === value));
    const nextIdx = (idx + dir + options.length) % options.length;
    onChange(options[nextIdx].id);
    rowRef.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[nextIdx]?.focus({ preventScroll: true });
  };
  return (
    <div ref={rowRef} className="su-seg" role="radiogroup" aria-label={label} onKeyDown={onKey}>
      {options.map((o) => {
        const on = o.id === value;
        return (
          <button
            key={o.id}
            type="button"
            role="radio"
            aria-checked={on}
            tabIndex={on ? 0 : -1}
            disabled={disabled}
            className={on ? "on" : undefined}
            onClick={() => onChange(o.id)}
          >
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

function ProviderCard({
  provider,
  agentsMap,
  rechecking,
  onRecheck,
  onSetupUpdate,
  say,
}: {
  provider: ProviderConnection;
  agentsMap: Map<string, AgentInfo>;
  rechecking: boolean;
  onRecheck: () => void;
  onSetupUpdate: (next: SetupStateDoc) => void;
  say: (text: string) => void;
}) {
  const [keyOpen, setKeyOpen] = useState(false);
  const [keyDraft, setKeyDraft] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [savingKey, setSavingKey] = useState(false);
  const [disconnecting, setDisconnecting] = useState(false);
  const [cardError, setCardError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const copyTimer = useRef<number>();
  const keyInputId = useId();

  useEffect(() => () => window.clearTimeout(copyTimer.current), []);

  const handleCopy = async () => {
    if (!provider.cli_command) return;
    const ok = await copyText(provider.cli_command);
    if (!ok) return;
    setCopied(true);
    window.clearTimeout(copyTimer.current);
    copyTimer.current = window.setTimeout(() => setCopied(false), 1800);
  };

  const handleSaveKey = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = keyDraft.trim();
    if (!trimmed) {
      setCardError("Enter an API key to continue.");
      return;
    }
    setSavingKey(true);
    setCardError(null);
    try {
      const next = await api.connectAccount(provider.id, trimmed);
      onSetupUpdate(next);
      setKeyDraft("");
      setShowKey(false);
      setKeyOpen(false);
      say(`${provider.name} connected`);
    } catch (err) {
      setCardError((err as Error).message || "Could not save API key.");
    } finally {
      setSavingKey(false);
    }
  };

  const handleDisconnect = async () => {
    setDisconnecting(true);
    setCardError(null);
    try {
      const next = await api.disconnectAccount(provider.id);
      onSetupUpdate(next);
      say(`${provider.name} disconnected`);
    } catch (err) {
      setCardError((err as Error).message || "Could not disconnect account.");
    } finally {
      setDisconnecting(false);
    }
  };

  const toggleKeyForm = () => {
    setCardError(null);
    setKeyOpen((v) => !v);
  };

  return (
    <article className={`su-prov-card${provider.connected ? " is-connected" : ""}`}>
      <div className="su-prov-top">
        <div className="su-prov-id">
          <BrandIcon kind="provider" id={resolveProviderIconId(provider)} name={provider.name} size={24} />
          <div className="su-prov-titles">
            <h3 className="su-prov-name">{provider.name}</h3>
            <span className="su-prov-sub">{methodText(provider)}</span>
          </div>
        </div>
        <span className={`su-status-pill ${provider.connected ? "ok" : "off"}`}>
          <span className="su-status-dot" aria-hidden="true" />
          {provider.connected ? "Connected" : provider.method === "unknown" ? "Not checked" : "Not connected"}
        </span>
      </div>

      {provider.identity && (
        <div className="su-ident-row">
          <span className="su-ident-lbl">Identity</span>
          <code className="su-ident-val" title={provider.identity}>{provider.identity}</code>
        </div>
      )}

      {provider.agents.length > 0 && (
        <div className="su-badges" aria-label={`Agents using ${provider.name}`}>
          {provider.agents.map((agentId) => {
            const info = agentsMap.get(agentId);
            const label = agentDisplay(agentId, info?.display);
            const hasIcon = Boolean(agentBrand(agentId));
            return (
              <span key={agentId} className="su-agent-badge">
                {hasIcon && <BrandIcon kind="agent" id={agentId} name={label} size={13} />}
                <span>{label}</span>
              </span>
            );
          })}
        </div>
      )}

      {provider.note && <p className="su-prov-note">{provider.note}</p>}

      {provider.cli_command && (
        <div className="su-cli-row">
          <code className="su-cli-cmd" title={provider.cli_command}>{provider.cli_command}</code>
          <button
            type="button"
            className={`su-mini-btn${copied ? " copied" : ""}`}
            onClick={() => void handleCopy()}
            aria-label={`Copy command: ${provider.cli_command}`}
          >
            {copied ? "Copied" : "Copy"}
          </button>
          <button
            type="button"
            className="su-mini-btn"
            onClick={onRecheck}
            disabled={rechecking}
            aria-busy={rechecking || undefined}
          >
            {rechecking ? "Checking…" : "Re-check"}
          </button>
        </div>
      )}

      {(provider.supports_api_key || (provider.connected && provider.method === "api_key")) && (
        <div className="su-prov-actions">
          <div className="su-prov-actions-l">
            {provider.supports_api_key && (
              <Button size="sm" on={keyOpen} onClick={toggleKeyForm} disabled={savingKey || disconnecting}>
                {keyOpen ? "Cancel" : provider.connected && provider.method === "api_key" ? "Update API Key" : "Connect API Key"}
              </Button>
            )}
          </div>
          {provider.connected && provider.method === "api_key" && (
            <Button
              size="sm"
              variant="quiet"
              className="su-disconnect-btn"
              onClick={() => void handleDisconnect()}
              disabled={disconnecting || savingKey}
              aria-busy={disconnecting || undefined}
            >
              {disconnecting ? "Disconnecting…" : "Disconnect"}
            </Button>
          )}
        </div>
      )}

      {keyOpen && (
        <form className="su-key-form" onSubmit={(e) => void handleSaveKey(e)}>
          <label className="sr-only" htmlFor={keyInputId}>{provider.name} API key</label>
          <div className="su-key-row">
            <div className="su-key-input-wrap">
              <input
                id={keyInputId}
                type={showKey ? "text" : "password"}
                className="su-input su-key-input code"
                value={keyDraft}
                onChange={(e) => {
                  setKeyDraft(e.target.value);
                  if (cardError) setCardError(null);
                }}
                placeholder={provider.env_var ? `Paste ${provider.env_var}…` : "Paste API key…"}
                autoComplete="off"
                spellCheck={false}
                autoFocus
                disabled={savingKey}
              />
              <button
                type="button"
                className="su-key-vis"
                onClick={() => setShowKey((s) => !s)}
                aria-label={showKey ? "Hide API key" : "Show API key"}
              >
                {showKey ? "Hide" : "Show"}
              </button>
            </div>
            <Button type="submit" variant="fill" size="sm" disabled={savingKey} aria-busy={savingKey || undefined}>
              {savingKey ? "Saving…" : "Save key"}
            </Button>
          </div>
          {provider.env_var && (
            <div className="su-key-hint">
              <span>Stored locally for <code className="code">{provider.env_var}</code></span>
            </div>
          )}
          {cardError && <div role="alert" className="su-inline-err">{cardError}</div>}
        </form>
      )}

      {!keyOpen && cardError && <div role="alert" className="su-inline-err">{cardError}</div>}
    </article>
  );
}

function updateBadgeInfo(u: UpdateStatusDoc | null, checking: boolean, applying: boolean): { text: string; tone: "ok" | "warn" | "err" | "off" } {
  if (applying || u?.status === "downloading") return { text: "Downloading…", tone: "warn" };
  if (checking || u?.status === "checking") return { text: "Checking…", tone: "off" };
  if (!u) return { text: "Unknown", tone: "off" };
  if (u.status === "ready_to_restart") return { text: "Ready to restart", tone: "ok" };
  if (u.status === "downloaded") return { text: "Downloaded, not installed", tone: "warn" };
  if (u.status === "error") return { text: "Error", tone: "err" };
  if (u.update_available || u.status === "available") {
    const v = u.latest_version ? `v${stripVersionPrefix(u.latest_version)}` : "";
    return { text: v ? `Update ${v} available` : "Update available", tone: "ok" };
  }
  return { text: "Up to date", tone: "off" };
}

export function SetupScreen() {
  const { agents, agentsError, boot, say } = useStore();
  const appearance = useSyncExternalStore(subscribeAppearance, getAppearance, () => DEFAULT_APPEARANCE);

  const [section, setSection] = useState<SectionId>("accounts");
  const navRef = useRef<HTMLDivElement>(null);

  const [setupState, setSetupState] = useState<SetupStateDoc | null>(null);
  const [setupLoading, setSetupLoading] = useState(true);
  const [setupError, setSetupError] = useState<string | null>(null);
  const [recheckingSetup, setRecheckingSetup] = useState(false);

  const [completing, setCompleting] = useState(false);
  const [completeError, setCompleteError] = useState<string | null>(null);

  const [cwdDraft, setCwdDraft] = useState("");
  const cwdDirty = useRef(false);
  const [permissionDraft, setPermissionDraft] = useState<"bypass" | "ask">("bypass");
  const [agentDraft, setAgentDraft] = useState<string>("");
  const [savingWorkspace, setSavingWorkspace] = useState(false);
  const [workspaceSaved, setWorkspaceSaved] = useState(false);
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);
  const workspaceSavedTimer = useRef<number>();
  const cwdInputId = useId();
  const agentSelectId = useId();

  const [updateStatus, setUpdateStatus] = useState<UpdateStatusDoc | null>(null);
  const [updateLoading, setUpdateLoading] = useState(true);
  const [updateLoadError, setUpdateLoadError] = useState<string | null>(null);
  const [checkingUpdates, setCheckingUpdates] = useState(false);
  const [prefsBusy, setPrefsBusy] = useState(false);
  const [applyingUpdate, setApplyingUpdate] = useState(false);
  const [updateActionError, setUpdateActionError] = useState<string | null>(null);

  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      window.clearTimeout(workspaceSavedTimer.current);
    };
  }, []);

  const home = userHome(boot?.home);

  const syncSetupState = useCallback((doc: SetupStateDoc) => {
    setSetupState(doc);
    setPermissionDraft(doc.permission);
    setAgentDraft(doc.default_agent ?? "");
    if (!cwdDirty.current && doc.default_cwd) {
      setCwdDraft(doc.default_cwd);
    }
  }, []);

  const loadSetup = useCallback(async (isRecheck = false) => {
    if (isRecheck) setRecheckingSetup(true);
    else setSetupLoading(true);
    setSetupError(null);
    try {
      const doc = await api.setupState();
      if (!mounted.current) return;
      syncSetupState(doc);
    } catch (err) {
      if (!mounted.current) return;
      setSetupError((err as Error).message || "Could not load account setup state.");
    } finally {
      if (mounted.current) {
        setSetupLoading(false);
        setRecheckingSetup(false);
      }
    }
  }, [syncSetupState]);

  const loadUpdates = useCallback(async () => {
    setUpdateLoading(true);
    setUpdateLoadError(null);
    try {
      const doc = await api.updateStatus();
      if (!mounted.current) return;
      setUpdateStatus(doc);
    } catch (err) {
      if (!mounted.current) return;
      setUpdateLoadError((err as Error).message || "Could not load update status.");
    } finally {
      if (mounted.current) setUpdateLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadSetup(false);
    void loadUpdates();
  }, [loadSetup, loadUpdates]);

  useEffect(() => {
    if (cwdDirty.current || cwdDraft) return;
    const fallback = setupState?.default_cwd || boot?.default_folder || boot?.cwd_default || "";
    if (fallback) setCwdDraft(fallback);
  }, [boot, setupState?.default_cwd, cwdDraft]);

  const agentsMap = useMemo(() => new Map(agents.map((a) => [a.name, a])), [agents]);
  const installedAgents = useMemo(() => agents.filter((a) => a.installed), [agents]);

  const providers = setupState?.providers ?? [];
  const connectedCount = useMemo(() => providers.filter((p) => p.connected).length, [providers]);
  const totalProviders = providers.length;
  const pctConnected = totalProviders > 0 ? Math.round((connectedCount / totalProviders) * 100) : 0;

  const auraVersion = stripVersionPrefix(updateStatus?.current_version ?? boot?.version ?? "0.9.0");
  const updateBadge = updateBadgeInfo(updateStatus, checkingUpdates, applyingUpdate);

  const handleStartBuilding = async () => {
    setCompleting(true);
    setCompleteError(null);
    try {
      const doc = await api.completeSetup({ completed: true });
      if (mounted.current) syncSetupState(doc);
      go("start");
    } catch (err) {
      if (mounted.current) {
        const msg = (err as Error).message || "Could not complete setup.";
        setCompleteError(msg);
        say(msg);
      }
    } finally {
      if (mounted.current) setCompleting(false);
    }
  };

  const handleSaveWorkspace = async (e: FormEvent) => {
    e.preventDefault();
    const cleaned = cwdDraft.trim();
    if (!cleaned) {
      setWorkspaceError("Enter a default working folder.");
      return;
    }
    setSavingWorkspace(true);
    setWorkspaceError(null);
    setWorkspaceSaved(false);
    try {
      const doc = await api.completeSetup({
        default_cwd: cleaned,
        default_agent: agentDraft || null,
        permission: permissionDraft,
      });
      if (!mounted.current) return;
      cwdDirty.current = false;
      syncSetupState(doc);
      setWorkspaceSaved(true);
      window.clearTimeout(workspaceSavedTimer.current);
      workspaceSavedTimer.current = window.setTimeout(() => {
        if (mounted.current) setWorkspaceSaved(false);
      }, 2400);
      say("Workspace defaults saved");
    } catch (err) {
      if (mounted.current) setWorkspaceError((err as Error).message || "Could not save workspace settings.");
    } finally {
      if (mounted.current) setSavingWorkspace(false);
    }
  };

  const handlePermissionChange = async (permission: "bypass" | "ask") => {
    const prev = permissionDraft;
    setPermissionDraft(permission);
    setWorkspaceError(null);
    setSavingWorkspace(true);
    try {
      const doc = await api.completeSetup({ permission });
      if (mounted.current) syncSetupState(doc);
    } catch (err) {
      if (mounted.current) {
        setPermissionDraft(prev);
        setWorkspaceError((err as Error).message || "Could not update default permission.");
      }
    } finally {
      if (mounted.current) setSavingWorkspace(false);
    }
  };

  const handleDefaultAgentChange = async (nextAgent: string) => {
    const prev = agentDraft;
    setAgentDraft(nextAgent);
    setWorkspaceError(null);
    setSavingWorkspace(true);
    try {
      const doc = await api.completeSetup({ default_agent: nextAgent || null });
      if (mounted.current) syncSetupState(doc);
    } catch (err) {
      if (mounted.current) {
        setAgentDraft(prev);
        setWorkspaceError((err as Error).message || "Could not update default agent.");
      }
    } finally {
      if (mounted.current) setSavingWorkspace(false);
    }
  };

  const publishUpdate = (doc: UpdateStatusDoc) => {
    setUpdateStatus(doc);
    window.dispatchEvent(new CustomEvent("aura:update-status", { detail: doc }));
  };

  const handleCheckUpdates = async () => {
    setCheckingUpdates(true);
    setUpdateActionError(null);
    try {
      const doc = await api.checkUpdates();
      if (mounted.current) publishUpdate(doc);
    } catch (err) {
      if (mounted.current) setUpdateActionError((err as Error).message || "Update check failed.");
    } finally {
      if (mounted.current) setCheckingUpdates(false);
    }
  };

  const handleUpdatePrefs = async (body: { channel?: "stable" | "beta"; auto_check?: boolean }) => {
    setPrefsBusy(true);
    setUpdateActionError(null);
    try {
      const doc = await api.setUpdatePrefs(body);
      if (mounted.current) publishUpdate(doc);
    } catch (err) {
      if (mounted.current) setUpdateActionError((err as Error).message || "Could not save update preferences.");
    } finally {
      if (mounted.current) setPrefsBusy(false);
    }
  };

  const handleApplyUpdate = async () => {
    setApplyingUpdate(true);
    setUpdateActionError(null);
    try {
      const doc = await api.applyUpdate();
      if (mounted.current) {
        publishUpdate(doc);
        // Only an update that replaced what AURA runs from (the Linux AppImage) is applied by a restart; a staged
        // macOS bundle or Windows installer is only downloaded, and the hint says what to do with it.
        if (doc.status === "ready_to_restart") say(doc.install_hint ?? "Installed: restart Partita to run the update");
        else if (doc.status === "downloaded") say(doc.install_hint ?? `Downloaded and checked, not installed: ${doc.staged_path ?? "~/.aura-ai/updates/staged"}`);
      }
    } catch (err) {
      if (mounted.current) {
        setUpdateActionError((err as Error).message || "Could not install update.");
        api.updateStatus().then((doc) => { if (mounted.current) publishUpdate(doc); }).catch(() => undefined);
      }
    } finally {
      if (mounted.current) setApplyingUpdate(false);
    }
  };

  const onNavKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const dir = e.key === "ArrowDown" || e.key === "ArrowRight" ? 1 : e.key === "ArrowUp" || e.key === "ArrowLeft" ? -1 : 0;
    if (!dir) return;
    e.preventDefault();
    const idx = Math.max(0, SECTIONS.findIndex((s) => s.id === section));
    const nextIdx = (idx + dir + SECTIONS.length) % SECTIONS.length;
    setSection(SECTIONS[nextIdx].id);
    navRef.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[nextIdx]?.focus({ preventScroll: true });
  };

  const onThemeKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const dir = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
    if (!dir) return;
    e.preventDefault();
    const idx = Math.max(0, THEMES.findIndex((t) => t.id === appearance.theme));
    const nextIdx = (idx + dir + THEMES.length) % THEMES.length;
    setThemeMode(THEMES[nextIdx].id);
    (e.currentTarget.querySelectorAll<HTMLButtonElement>('[role="radio"]')[nextIdx])?.focus({ preventScroll: true });
  };

  const navBadge = (id: SectionId): { text: string; accent?: boolean } | null => {
    if (id === "accounts") {
      return setupState ? { text: `${connectedCount}/${totalProviders}`, accent: connectedCount > 0 } : null;
    }
    if (id === "agents") {
      return agents.length > 0 ? { text: `${installedAgents.length}/${agents.length}` } : null;
    }
    if (id === "workspace") {
      const lbl = THEMES.find((t) => t.id === appearance.theme)?.label ?? "System";
      return { text: lbl };
    }
    if (updateStatus?.update_available) return { text: "Update", accent: true };
    return { text: `v${auraVersion}` };
  };

  const checkedAgo = ageOf(updateStatus?.checked_at);
  const lastCheckedText = updateStatus?.checked_at
    ? checkedAgo || "just now"
    : "Not checked yet";

  const renderSection = (): ReactNode => {
    if (section === "accounts") {
      return (
        <section className="su-panel" role="tabpanel" aria-labelledby="su-tab-accounts">
          <div className="su-sec-head">
            <div>
              <h2>Connect Your Accounts</h2>
              <p>Sign in with your coding agent CLIs or attach API keys locally. Partita detects existing sessions automatically.</p>
            </div>
            <div className="su-sec-actions">
              <Button size="sm" onClick={() => void loadSetup(true)} disabled={recheckingSetup || setupLoading} aria-busy={recheckingSetup || undefined}>
                {recheckingSetup && <span className="su-spin" aria-hidden="true" />}
                <span>{recheckingSetup ? "Checking…" : "Re-check all"}</span>
              </Button>
            </div>
          </div>

          {setupError && (
            <div className="su-err-row">
              <ErrorLine error={setupError} />
              <Button size="sm" onClick={() => void loadSetup(true)}>Retry</Button>
            </div>
          )}

          {setupLoading && !setupState && !setupError && (
            <div className="su-prov-grid">
              {Array.from({ length: 6 }, (_, i) => (
                <div key={i} className="su-prov-card">
                  <SkeletonGroup label="Loading provider accounts">
                    <Skeleton w="62%" h={16} />
                    <Skeleton w="42%" h={12} />
                    <Skeleton w="88%" h={28} />
                  </SkeletonGroup>
                </div>
              ))}
            </div>
          )}

          {setupState && providers.length === 0 && (
            <div className="su-card">
              <p className="su-prov-note">No provider integrations were returned by the server.</p>
            </div>
          )}

          {providers.length > 0 && (
            <div className="su-prov-grid">
              {providers.map((p) => (
                <ProviderCard
                  key={p.id}
                  provider={p}
                  agentsMap={agentsMap}
                  rechecking={recheckingSetup}
                  onRecheck={() => void loadSetup(true)}
                  onSetupUpdate={syncSetupState}
                  say={say}
                />
              ))}
            </div>
          )}
        </section>
      );
    }

    if (section === "agents") {
      return (
        <section className="su-panel" role="tabpanel" aria-labelledby="su-tab-agents">
          <div className="su-sec-head">
            <div>
              <h2>Installed Agents</h2>
              <p>Detected CLI coding agents, runtime drivers, and installation status on this machine.</p>
            </div>
            <div className="su-sec-actions">
              <a className="btn sm quiet" href="#/doctor">Open Doctor →</a>
            </div>
          </div>

          {agentsError && <ErrorLine error={agentsError} />}

          {agents.length === 0 && !agentsError ? (
            <div className="su-card">
              <SkeletonGroup label="Loading installed agents">
                <Skeleton w="55%" h={16} />
                <Skeleton w="80%" h={14} />
                <Skeleton w="70%" h={14} />
              </SkeletonGroup>
            </div>
          ) : (
            <div className="su-agent-list">
              {agents.map((a) => {
                const display = agentDisplay(a.name, a.display);
                const showRaw = display.toLowerCase() !== a.name.toLowerCase();
                return (
                  <div key={a.name} className={`su-agent-row${a.installed ? "" : " off"}`}>
                    <div className="su-agent-lead">
                      <BrandIcon kind="agent" id={a.name} name={display} size={22} />
                      <div className="su-agent-tx">
                        <div className="su-agent-nm">
                          <span>{display}</span>
                          {showRaw && <span className="code su-agent-id">{a.name}</span>}
                          {a.version && <span className="code su-agent-id">{a.version}</span>}
                        </div>
                        {a.path ? (
                          <span className="code su-agent-path" title={a.path}>{tildePath(a.path, home)}</span>
                        ) : a.version_error ? (
                          <span className="su-agent-path">{a.version_error}</span>
                        ) : null}
                      </div>
                    </div>

                    <div className="su-agent-meta">
                      <span className="su-chip-muted">{driverLabel(a.driver)}</span>
                      {a.builds.length > 0 && (
                        <span className="su-chip-muted">{a.builds.length} {a.builds.length === 1 ? "build" : "builds"}</span>
                      )}
                      {a.patch?.state && a.patch.state !== "unpatched" && (
                        <span className="su-chip-muted">{a.patch.state}</span>
                      )}
                    </div>

                    <div className="su-agent-right">
                      <span className={`su-status-pill ${a.installed ? "ok" : "off"}`}>
                        <span className="su-status-dot" aria-hidden="true" />
                        {a.installed ? "Ready" : "Not installed"}
                      </span>
                      <a className="su-doc-link" href="#/doctor">Diagnostics →</a>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      );
    }

    if (section === "workspace") {
      return (
        <section className="su-panel" role="tabpanel" aria-labelledby="su-tab-workspace">
          <div className="su-sec-head">
            <div>
              <h2>Workspace &amp; Theme</h2>
              <p>Default launch folder, permission guardrail, and Partita Studio look and feel.</p>
            </div>
          </div>

          {workspaceError && <ErrorLine error={workspaceError} />}

          <div className="su-card">
            <div className="su-card-hd">
              <h3>Workspace Defaults</h3>
              {workspaceSaved && <span className="su-saved-hint" role="status">Saved</span>}
            </div>

            <div className="su-setting-row">
              <div className="su-setting-info">
                <label className="su-setting-lbl" htmlFor={cwdInputId}>Default working folder</label>
                <p className="su-setting-desc">Starting directory prefilled on the Start canvas when launching a new session.</p>
              </div>
              <div className="su-setting-ctrl">
                <form className="su-folder-form" onSubmit={(e) => void handleSaveWorkspace(e)}>
                  <input
                    id={cwdInputId}
                    type="text"
                    className="su-input code"
                    value={tildePath(cwdDraft, home)}
                    title={cwdDraft}
                    onChange={(e) => {
                      cwdDirty.current = true;
                      setCwdDraft(expandTilde(e.target.value, home));
                      if (workspaceSaved) setWorkspaceSaved(false);
                      if (workspaceError) setWorkspaceError(null);
                    }}
                    placeholder="~/Projects"
                    spellCheck={false}
                  />
                  <Button type="submit" variant="fill" size="sm" disabled={savingWorkspace} aria-busy={savingWorkspace || undefined}>
                    {savingWorkspace ? "Saving…" : "Save"}
                  </Button>
                </form>
              </div>
            </div>

            <div className="su-setting-row">
              <div className="su-setting-info">
                <span className="su-setting-lbl">Default permissions</span>
                <p className="su-setting-desc">Controls whether new sessions run tools autonomously or pause for approval.</p>
              </div>
              <div className="su-setting-ctrl">
                <SegmentedRadio
                  label="Default permissions"
                  options={PERMISSIONS}
                  value={permissionDraft}
                  disabled={savingWorkspace}
                  onChange={(p) => void handlePermissionChange(p)}
                />
              </div>
            </div>

            <div className="su-setting-row">
              <div className="su-setting-info">
                <label className="su-setting-lbl" htmlFor={agentSelectId}>Default coding agent</label>
                <p className="su-setting-desc">Preferred CLI agent preselected when opening a new session.</p>
              </div>
              <div className="su-setting-ctrl">
                <select
                  id={agentSelectId}
                  className="su-select"
                  value={agentDraft}
                  disabled={savingWorkspace}
                  onChange={(e) => void handleDefaultAgentChange(e.target.value)}
                >
                  <option value="">Auto (first ready agent)</option>
                  {agents.map((a) => (
                    <option key={a.name} value={a.name} disabled={!a.installed}>
                      {agentDisplay(a.name, a.display)}{a.installed ? "" : " (Not installed)"}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          </div>

          <div className="su-card">
            <div className="su-card-hd">
              <h3>Appearance</h3>
              <span className="su-card-hd-meta">Applies live across Partita Studio</span>
            </div>

            <div className="su-setting-row">
              <div className="su-setting-info">
                <span className="su-setting-lbl">Theme</span>
                <p className="su-setting-desc">Follow macOS appearance automatically or lock Neutral Graphite Dark or Light Studio.</p>
              </div>
              <div className="su-setting-ctrl">
                <div className="su-themes" role="radiogroup" aria-label="Theme" onKeyDown={onThemeKey}>
                  {THEMES.map((t) => {
                    const checked = appearance.theme === t.id;
                    return (
                      <button
                        key={t.id}
                        type="button"
                        role="radio"
                        aria-checked={checked}
                        tabIndex={checked ? 0 : -1}
                        className={`su-theme-card${checked ? " on" : ""}`}
                        onClick={() => setThemeMode(t.id)}
                      >
                        <span className={`su-preview ${t.id}`} aria-hidden="true">
                          <span className="su-prev-top" />
                          <span className="su-prev-card">
                            <span className="su-prev-bar" />
                          </span>
                        </span>
                        <span>{t.label}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>

            <div className="su-setting-row">
              <div className="su-setting-info">
                <span className="su-setting-lbl">Density</span>
                <p className="su-setting-desc">Adjust card padding and list spacing across screens.</p>
              </div>
              <div className="su-setting-ctrl">
                <SegmentedRadio label="Density" options={DENSITIES} value={appearance.density} onChange={setDensity} />
              </div>
            </div>

            <div className="su-setting-row">
              <div className="su-setting-info">
                <span className="su-setting-lbl">Text size</span>
                <p className="su-setting-desc">Scale UI typography and monospace readouts.</p>
              </div>
              <div className="su-setting-ctrl">
                <SegmentedRadio label="Text size" options={TEXT_SIZES} value={appearance.text} onChange={setTextSize} />
              </div>
            </div>
          </div>
        </section>
      );
    }

    return (
      <section className="su-panel" role="tabpanel" aria-labelledby="su-tab-updates">
        <div className="su-sec-head">
          <div>
            <h2>Over-The-Air Updates</h2>
            <p>Check for signed Partita Studio releases, switch channels, and install OTA updates.</p>
          </div>
          <div className="su-sec-actions">
            <Button
              size="sm"
              onClick={() => void handleCheckUpdates()}
              disabled={checkingUpdates || applyingUpdate || updateLoading}
              aria-busy={checkingUpdates || undefined}
            >
              {checkingUpdates && <span className="su-spin" aria-hidden="true" />}
              <span>{checkingUpdates ? "Checking…" : "Check for updates"}</span>
            </Button>
          </div>
        </div>

        {updateLoadError && (
          <div className="su-err-row">
            <ErrorLine error={updateLoadError} />
            <Button size="sm" onClick={() => void loadUpdates()}>Retry</Button>
          </div>
        )}

        {updateActionError && <ErrorLine error={updateActionError} />}

        {updateLoading && !updateStatus && !updateLoadError ? (
          <div className="su-card">
            <SkeletonGroup label="Loading update status">
              <Skeleton w="45%" h={18} />
              <Skeleton w="70%" h={14} />
              <Skeleton w="100%" h={34} />
            </SkeletonGroup>
          </div>
        ) : (
          <>
            <div className="su-card">
              <div className="su-upd-top">
                <div className="su-upd-ver">
                  <strong>Partita v{auraVersion}</strong>
                  <span title={updateStatus?.checked_at ? new Date(updateStatus.checked_at).toLocaleString() : undefined}>
                    Last checked: {lastCheckedText}
                  </span>
                </div>
                <span className={`su-status-pill ${updateBadge.tone}`}>
                  <span className="su-status-dot" aria-hidden="true" />
                  {updateBadge.text}
                </span>
              </div>

              {updateStatus?.error && <ErrorLine error={updateStatus.error} />}

              {updateStatus && (
                <div className="su-kv-grid">
                  <div className="su-kv-item">
                    <span>Current version</span>
                    <b>v{stripVersionPrefix(updateStatus.current_version)}</b>
                  </div>
                  <div className="su-kv-item">
                    <span>Latest version</span>
                    <b>{updateStatus.latest_version ? `v${stripVersionPrefix(updateStatus.latest_version)}` : "–"}</b>
                  </div>
                  <div className="su-kv-item">
                    <span>Channel</span>
                    <b>{updateStatus.channel}</b>
                  </div>
                  <div className="su-kv-item">
                    <span>Manifest</span>
                    <b title={updateStatus.manifest_url}>{updateStatus.manifest_url || "–"}</b>
                  </div>
                </div>
              )}
            </div>

            {(updateStatus?.update_available || updateStatus?.status === "ready_to_restart") && (
              <div className="su-release-card">
                <div className="su-release-hd">
                  <h3>
                    {updateStatus.latest_version
                      ? `Partita v${stripVersionPrefix(updateStatus.latest_version)} release notes`
                      : "Release notes"}
                  </h3>
                  <span className={`su-status-pill ${updateStatus.status === "ready_to_restart" ? "ok" : "warn"}`}>
                    <span className="su-status-dot" aria-hidden="true" />
                    {updateStatus.status === "ready_to_restart" ? "Ready to restart" : updateStatus.status === "downloaded" ? "Downloaded, not installed" : "Update available"}
                  </span>
                </div>

                {updateStatus.notes ? (
                  <div className="su-release-notes">
                    <Rich text={updateStatus.notes} />
                  </div>
                ) : (
                  <p className="su-prov-note">A new Partita Studio release is ready to download and verify.</p>
                )}

                <div className="su-release-ft">
                  <span className="su-release-meta" title={updateStatus.sha256 ?? undefined}>
                    {updateStatus.sha256 ? `SHA-256 ${updateStatus.sha256.slice(0, 16)}…` : updateStatus.download_url ?? ""}
                  </span>
                  {updateStatus.status === "ready_to_restart" || updateStatus.status === "downloaded" ? (
                    <span className="su-saved-hint">
                      {updateStatus.install_hint ??
                        (updateStatus.status === "ready_to_restart" ? "Installed and verified — restart Partita to finish updating." : "Downloaded and verified, not installed.")}
                    </span>
                  ) : updateStatus.can_apply === false ? (
                    <span className="su-saved-hint">{updateStatus.install_hint ?? "This copy of Partita cannot update itself; install the update from the release page."}</span>
                  ) : (
                    <Button
                      variant="fill"
                      onClick={() => void handleApplyUpdate()}
                      disabled={applyingUpdate || updateStatus.status === "downloading"}
                      aria-busy={applyingUpdate || updateStatus.status === "downloading" || undefined}
                    >
                      {(applyingUpdate || updateStatus.status === "downloading") && <span className="su-spin" aria-hidden="true" />}
                      <span>{applyingUpdate || updateStatus.status === "downloading" ? "Downloading…" : "Download update"}</span>
                    </Button>
                  )}
                </div>
                {updateStatus.status === "available" && updateStatus.can_apply !== false && updateStatus.install_hint && (
                  <p className="su-prov-note">{updateStatus.install_hint}</p>
                )}
              </div>
            )}

            <div className="su-card">
              <div className="su-card-hd">
                <h3>Update Preferences</h3>
                <span className="su-card-hd-meta">{updateStatus?.channel === "beta" ? "Early access builds" : "Recommended builds"}</span>
              </div>

              <div className="su-setting-row">
                <div className="su-setting-info">
                  <span className="su-setting-lbl">Release channel</span>
                  <p className="su-setting-desc">Choose Stable for production releases or Beta to preview upcoming builds.</p>
                </div>
                <div className="su-setting-ctrl">
                  <SegmentedRadio
                    label="Release channel"
                    options={CHANNELS}
                    value={updateStatus?.channel ?? "stable"}
                    disabled={prefsBusy || !updateStatus}
                    onChange={(channel) => void handleUpdatePrefs({ channel })}
                  />
                </div>
              </div>

              <div className="su-setting-row">
                <div className="su-setting-info">
                  <span className="su-setting-lbl">Automatic update checks</span>
                  <p className="su-setting-desc">Periodically check the manifest in the background without installing automatically.</p>
                </div>
                <div className="su-setting-ctrl">
                  <div className="su-switch-row">
                    <span className="su-setting-desc">
                      {updateStatus?.auto_check ? "Enabled" : "Disabled"}
                    </span>
                    <button
                      type="button"
                      role="switch"
                      aria-checked={Boolean(updateStatus?.auto_check)}
                      aria-label="Automatic update checks"
                      className="su-switch"
                      disabled={prefsBusy || !updateStatus}
                      onClick={() => void handleUpdatePrefs({ auto_check: !updateStatus?.auto_check })}
                    >
                      <span className="su-switch-knob" aria-hidden="true" />
                    </button>
                  </div>
                </div>
              </div>
            </div>
          </>
        )}
      </section>
    );
  };

  return (
    <main className="page-main su">
      <div className="su-shell">
        <aside className="su-rail">
          <div className="su-rail-head">
            <div className="su-eyebrow">
              <span className="su-eyebrow-dot" aria-hidden="true" />
              <span>Partita Studio</span>
            </div>
            <h1>Setup</h1>
            <p>Accounts, installed agents, workspace defaults, and updates.</p>
          </div>

          <div
            ref={navRef}
            className="su-nav"
            role="tablist"
            aria-label="Setup sections"
            aria-orientation="vertical"
            onKeyDown={onNavKey}
          >
            {SECTIONS.map((s) => {
              const active = section === s.id;
              const badge = navBadge(s.id);
              return (
                <button
                  key={s.id}
                  id={`su-tab-${s.id}`}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  tabIndex={active ? 0 : -1}
                  className={`su-nav-btn${active ? " on" : ""}`}
                  onClick={() => setSection(s.id)}
                >
                  <span className="su-nav-ic"><SectionIcon id={s.id} /></span>
                  <span className="su-nav-lbl">{s.label}</span>
                  {badge && <span className={`su-nav-badge${badge.accent ? " accent" : ""}`}>{badge.text}</span>}
                </button>
              );
            })}
          </div>

          <div className="su-rail-foot">
            <a className="su-rail-link" href="#/doctor">
              <span>System diagnostics</span>
              <span aria-hidden="true">→</span>
            </a>
            <a className="su-rail-link" href="#/routes">
              <span>Model routes</span>
              <span aria-hidden="true">→</span>
            </a>
          </div>
        </aside>

        <div className="su-main">
          <header className="su-progress" aria-label="Setup summary">
            <div className="su-prog-left">
              <div className="su-prog-line">
                <span className={`su-prog-dot${connectedCount > 0 ? " ok" : ""}`} aria-hidden="true" />
                <span>
                  {setupState
                    ? `${connectedCount} of ${totalProviders} accounts connected · Partita v${auraVersion}`
                    : `Setup studio · Partita v${auraVersion}`}
                </span>
                {setupState?.completed && <span className="su-prog-pill">Completed</span>}
              </div>
              <div className="su-prog-bar-row">
                <div className="su-prog-track" aria-hidden="true">
                  <div className="su-prog-fill" style={{ width: `${pctConnected}%` }} />
                </div>
                <span className="su-prog-sub">
                  {agents.length > 0
                    ? `${installedAgents.length} of ${agents.length} agents installed`
                    : "Scanning local agents…"}
                </span>
              </div>
            </div>

            <div className="su-prog-cta">
              <Button
                variant="fill"
                className="su-start-btn"
                onClick={() => void handleStartBuilding()}
                disabled={completing}
                aria-busy={completing || undefined}
              >
                {completing ? "Starting…" : "Start building →"}
              </Button>
            </div>
          </header>

          {completeError && <ErrorLine error={completeError} />}

          {renderSection()}
        </div>
      </div>
    </main>
  );
}

export default SetupScreen;
