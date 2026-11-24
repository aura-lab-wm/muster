import { memo, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState, type JSX } from "react";
import { api } from "../../api/client";
import type { PatcherActionReq, PatcherAgentSummary, PatcherPromptBlock, PatcherPromptsDoc } from "../../api/types";
import { BrandIcon } from "../../components/BrandIcon";
import "../../styles/patcher.css";

export interface PatcherBridgeProps {
  agent: string;
  compact?: boolean;
  onSimulateDelta?: (deltaTokens: number, label: string) => void;
}

type StatusFilter = "all" | "suppressed" | "edited" | "active";
type SortMode = "savings" | "tokens";
type BannerState = { tone: "ok" | "err" | "info"; text: string } | null;

const INITIAL_CAP = 80;

const AGENT_NAMES: Record<string, string> = {
  claude: "Claude Code",
  codex: "Codex",
  qwen: "Qwen Code",
  kimi: "Kimi Code",
  agy: "Antigravity",
  grok: "Grok",
  gemini: "Gemini CLI",
  opencode: "OpenCode",
};

function displayAgent(agent: string): string {
  const key = agent.trim().toLowerCase();
  return AGENT_NAMES[key] ?? (agent ? agent.slice(0, 1).toUpperCase() + agent.slice(1) : "Agent");
}

function fmtTokens(n: number | null | undefined): string {
  if (n == null || !Number.isFinite(n)) return "–";
  const abs = Math.abs(n);
  const sign = n < 0 ? "-" : "";
  if (abs >= 1_000_000) return `${sign}${(abs / 1_000_000).toFixed(1)}M`;
  if (abs >= 1_000) return `${sign}${(abs / 1_000).toFixed(1)}k`;
  return `${sign}${Math.round(abs).toLocaleString()}`;
}

function fmtSignedTokens(n: number): string {
  if (!Number.isFinite(n) || n === 0) return "0";
  const prefix = n > 0 ? "+" : "-";
  return `${prefix}${fmtTokens(Math.abs(n))}`;
}

function fmtBytes(n: number | null | undefined): string {
  if (n == null || !Number.isFinite(n)) return "–";
  if (n >= 1_048_576) return `${(n / 1_048_576).toFixed(2)} MB`;
  if (n >= 1_024) return `${(n / 1_024).toFixed(1)} KB`;
  return `${Math.round(n).toLocaleString()} B`;
}

function errMsg(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

function stateKind(state: string): "patched" | "stock" | "warn" {
  const s = state.trim().toLowerCase();
  if (s === "patched") return "patched";
  if (s === "stock") return "stock";
  return "warn";
}

function stateLabel(state: string): string {
  const s = state.trim();
  if (!s) return "Unknown";
  return s.slice(0, 1).toUpperCase() + s.slice(1);
}

const RefreshIcon = ({ spinning }: { spinning: boolean }) => (
  <svg
    className={spinning ? "pb-spinning" : undefined}
    width="13"
    height="13"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.6"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M13.5 8a5.5 5.5 0 1 1-1.8-4.1M13.5 2.5v3h-3" />
  </svg>
);

const SearchIcon = () => (
  <svg
    className="pb-search-ico"
    width="13"
    height="13"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.6"
    strokeLinecap="round"
    aria-hidden="true"
  >
    <circle cx="7" cy="7" r="4.5" />
    <path d="M10.5 10.5 14 14" />
  </svg>
);

const SimIcon = () => (
  <svg
    width="12"
    height="12"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.6"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M2.5 12.5 6 8.5l3 2 4.5-6" />
    <path d="M10.5 4.5h3v3" />
  </svg>
);

interface BlockRowProps {
  block: PatcherPromptBlock;
  busy: boolean;
  disabled: boolean;
  canSimulate: boolean;
  onSimulate: (block: PatcherPromptBlock) => void;
  onToggle: (block: PatcherPromptBlock) => void;
}

const PromptBlockRow = memo(function PromptBlockRow({
  block,
  busy,
  disabled,
  canSimulate,
  onSimulate,
  onToggle,
}: BlockRowProps) {
  const isSuppressed = block.status === "suppressed";
  const statusText = isSuppressed ? "Suppressed" : block.status === "edited" ? "Edited" : "Active";
  const deltaClass = block.delta_tokens < 0 ? "saved" : block.delta_tokens > 0 ? "added" : "zero";
  const simDelta = isSuppressed ? Math.abs(block.delta_tokens || block.tokens) : -block.tokens;

  return (
    <div className={`pb-row${isSuppressed ? " is-suppressed" : ""}`} role="row">
      <div role="cell">
        <span className={`pb-status ${block.status}`}>
          <i className="pb-status-dot" aria-hidden="true" />
          {statusText}
        </span>
      </div>

      <div className="pb-blk-main" role="cell">
        <span className="pb-blk-title" title={block.title || block.id}>
          {block.title || block.id}
        </span>
        <span className="pb-blk-meta">
          <code className="pb-blk-id" title={block.id}>
            {block.id}
          </code>
          {block.category && <span className="pb-cat-chip">{block.category}</span>}
        </span>
      </div>

      <div className="pb-tok" role="cell" title={`${block.tokens.toLocaleString()} tokens`}>
        {fmtTokens(block.tokens)}
      </div>

      <div className="pb-delta-cell" role="cell">
        <span
          className={`pb-delta ${deltaClass}`}
          title={
            block.delta_tokens === 0
              ? "No delta vs stock"
              : `${block.delta_tokens > 0 ? "+" : ""}${block.delta_tokens.toLocaleString()} tokens vs stock`
          }
        >
          {block.delta_tokens === 0 ? "—" : fmtSignedTokens(block.delta_tokens)}
        </span>
      </div>

      <div className="pb-row-acts" role="cell">
        {canSimulate && (
          <button
            type="button"
            className="pb-rbtn sim"
            disabled={simDelta === 0}
            title={
              simDelta === 0
                ? "Zero token impact"
                : `Simulate ${fmtSignedTokens(simDelta)} tok in Break-Even Simulator`
            }
            onClick={() => onSimulate(block)}
          >
            Simulate
          </button>
        )}
        <button
          type="button"
          className={`pb-rbtn ${isSuppressed ? "enable" : "suppress"}`}
          disabled={busy || disabled}
          aria-busy={busy || undefined}
          onClick={() => onToggle(block)}
        >
          {busy && <span className="pb-spin" aria-hidden="true" />}
          {isSuppressed ? "Enable" : "Suppress"}
        </button>
      </div>
    </div>
  );
});

function SummaryMeters({ summary, blocks }: { summary: PatcherAgentSummary; blocks: PatcherPromptBlock[] }) {
  const hasTokens = summary.tokens_stock != null && summary.tokens_stock > 0 && summary.tokens_live != null;
  const stockTok = summary.tokens_stock ?? 0;
  const liveTok = summary.tokens_live ?? 0;
  const savedTok = summary.tokens_saved ?? (hasTokens ? stockTok - liveTok : 0);
  const savedPct =
    summary.saved_pct != null
      ? summary.saved_pct
      : stockTok > 0
        ? (savedTok / stockTok) * 100
        : 0;
  const grew = savedTok < 0;
  const growthTok = grew ? Math.abs(savedTok) : 0;
  const growthPct = grew
    ? Math.abs(savedPct) > 0
      ? Math.abs(savedPct)
      : stockTok > 0
        ? (growthTok / stockTok) * 100
        : 0
    : 0;

  const rawLivePct = stockTok > 0 ? Math.max(0, (liveTok / stockTok) * 100) : 0;
  const livePct = Math.min(100, rawLivePct);
  const savedBarPct = stockTok > 0 ? Math.min(100 - livePct, Math.max(0, (savedTok / stockTok) * 100)) : 0;

  // Derive block counts from summary if provided, otherwise fall back to loaded blocks array
  const activeCount = summary.blocks_active ?? blocks.filter((b) => b.status === "active").length;
  const suppressedCount = summary.blocks_suppressed ?? blocks.filter((b) => b.status === "suppressed").length;
  const editedCount = summary.blocks_edited ?? blocks.filter((b) => b.status === "edited").length;
  const hasBlockCounts =
    summary.blocks_total != null ||
    summary.blocks_active != null ||
    summary.blocks_suppressed != null ||
    summary.blocks_edited != null ||
    blocks.length > 0;

  const hasCap = summary.bytes_live != null && summary.bytes_cap != null && summary.bytes_cap > 0;
  const capRatio = hasCap ? (summary.bytes_live! / summary.bytes_cap!) * 100 : 0;
  const capOk = summary.cap_ok ?? (hasCap ? summary.bytes_live! <= summary.bytes_cap! : true);
  const capFillClass = !capOk ? "over" : capRatio >= 90 ? "near" : "";
  const capHeadroomBytes = hasCap ? summary.bytes_cap! - summary.bytes_live! : 0;

  if (!hasTokens && !hasBlockCounts && !hasCap) return null;

  return (
    <div className="pb-metrics">
      {(hasTokens || hasBlockCounts) && (
        <div className="pb-meter-box">
          <div className="pb-meter-top">
            <span className="pb-meter-k">Stock vs. Patched Prefix</span>
            {hasTokens ? (
              <span className="pb-meter-readout">
                <strong>{fmtTokens(liveTok)}</strong>
                <span>/ {fmtTokens(stockTok)} tok</span>
                {savedTok > 0 ? (
                  <span className="pb-saved-tag">
                    · Saved {fmtTokens(savedTok)} (-{Math.abs(savedPct).toFixed(1)}%)
                  </span>
                ) : grew ? (
                  <span className="pb-cap-headroom is-over">
                    · +{fmtTokens(growthTok)} tok (+{growthPct.toFixed(1)}%)
                  </span>
                ) : null}
              </span>
            ) : (
              <span className="pb-meter-readout">Token breakdown unavailable</span>
            )}
          </div>

          {hasTokens && (
            <div className="pb-bar-stack">
              <div
                className="pb-split-bar"
                role="img"
                aria-label={
                  grew
                    ? `Live prefix ${fmtTokens(liveTok)} of ${fmtTokens(stockTok)} stock tokens, grew +${fmtTokens(growthTok)} (+${growthPct.toFixed(1)}%)`
                    : `Live prefix ${fmtTokens(liveTok)} of ${fmtTokens(stockTok)} stock tokens, saved ${fmtTokens(savedTok)} (${Math.abs(savedPct).toFixed(1)}%)`
                }
              >
                <div className="pb-split-live" style={{ width: `${livePct}%` }} />
                {savedBarPct > 0 && <div className="pb-split-saved" style={{ width: `${savedBarPct}%` }} />}
              </div>
              <div className="pb-bar-props">
                <span className="is-live">Patched {rawLivePct.toFixed(1)}%</span>
                {savedTok > 0 ? (
                  <span className="is-saved">Trimmed -{Math.abs(savedPct).toFixed(1)}%</span>
                ) : grew ? (
                  <span className="pb-cap-headroom is-over">
                    +{fmtTokens(growthTok)} tok (+{growthPct.toFixed(1)}%)
                  </span>
                ) : (
                  <span>Stock 100%</span>
                )}
              </div>
            </div>
          )}

          {hasBlockCounts && (
            <div className="pb-counts">
              <span className="pb-count-it">
                <i className="pb-count-dot active" aria-hidden="true" />
                <b>{activeCount.toLocaleString()}</b> active
              </span>
              <span className="pb-count-it">
                <i className="pb-count-dot suppressed" aria-hidden="true" />
                <b>{suppressedCount.toLocaleString()}</b> suppressed
              </span>
              <span className="pb-count-it">
                <i className="pb-count-dot edited" aria-hidden="true" />
                <b>{editedCount.toLocaleString()}</b> edited
              </span>
            </div>
          )}
        </div>
      )}

      {hasCap && (
        <div className="pb-meter-box">
          <div className="pb-meter-top">
            <span className="pb-meter-k">Harness Byte Cap</span>
            <span className={`pb-cap-badge ${capOk ? "ok" : "over"}`}>
              <i className="pb-cap-dot" aria-hidden="true" />
              {capOk ? "OK" : "OVER"}
            </span>
          </div>

          <div className="pb-bar-stack">
            <div
              className="pb-cap-bar"
              role="progressbar"
              aria-valuenow={Math.min(100, Math.max(0, Math.round(capRatio)))}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuetext={`${Math.round(capRatio)}% of budget cap`}
              aria-label="Harness byte cap usage"
            >
              <div
                className={`pb-cap-fill${capFillClass ? ` ${capFillClass}` : ""}`}
                style={{ width: `${Math.min(100, Math.max(0, capRatio))}%` }}
              />
            </div>
            <div className="pb-bar-props">
              <span className={`pb-cap-headroom${!capOk ? " is-over" : ""}`}>
                {capOk
                  ? `${fmtBytes(Math.max(0, capHeadroomBytes))} headroom`
                  : `+${fmtBytes(Math.abs(capHeadroomBytes))} over cap`}
              </span>
              <span>{capRatio.toFixed(1)}% used</span>
            </div>
          </div>

          <div className="pb-cap-sub">
            <span>
              <b>{fmtBytes(summary.bytes_live)}</b> / {fmtBytes(summary.bytes_cap)}
            </span>
            <b>{capOk ? "Within cap" : "Trim required"}</b>
          </div>
        </div>
      )}
    </div>
  );
}

export function PatcherBridge({ agent, compact = false, onSimulateDelta }: PatcherBridgeProps): JSX.Element {
  const [doc, setDoc] = useState<PatcherPromptsDoc | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [fetchError, setFetchError] = useState<string | null>(null);
  const [banner, setBanner] = useState<BannerState>(null);

  const [query, setQuery] = useState("");
  const deferredQuery = useDeferredValue(query);
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [sortMode, setSortMode] = useState<SortMode>("savings");
  const [showAll, setShowAll] = useState(false);

  const [confirmApply, setConfirmApply] = useState(false);
  const [applying, setApplying] = useState(false);
  const [busyIds, setBusyIds] = useState<ReadonlySet<string>>(() => new Set());

  const reqSeqRef = useRef(0);
  const mountedRef = useRef(true);
  const activeAgentRef = useRef(agent);
  const agentEpochRef = useRef(0);
  if (activeAgentRef.current !== agent) {
    activeAgentRef.current = agent;
    agentEpochRef.current += 1;
  }

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const load = useCallback(
    async (silent = false) => {
      const targetAgent = agent;
      const epoch = agentEpochRef.current;
      const seq = ++reqSeqRef.current;
      if (silent) setRefreshing(true);
      else setLoading(true);
      setFetchError(null);
      try {
        const res = await api.patcherPrompts(targetAgent);
        if (!mountedRef.current || seq !== reqSeqRef.current || activeAgentRef.current !== targetAgent || agentEpochRef.current !== epoch) return;
        setDoc(res);
      } catch (e) {
        if (!mountedRef.current || seq !== reqSeqRef.current || activeAgentRef.current !== targetAgent || agentEpochRef.current !== epoch) return;
        setFetchError(errMsg(e));
      } finally {
        if (mountedRef.current && seq === reqSeqRef.current && activeAgentRef.current === targetAgent && agentEpochRef.current === epoch) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [agent],
  );

  // Reset per-agent transient controls and load fresh data on agent change
  useEffect(() => {
    setDoc(null);
    setFetchError(null);
    setBanner(null);
    setQuery("");
    setStatusFilter("all");
    setShowAll(false);
    setConfirmApply(false);
    setApplying(false);
    setBusyIds(new Set());
    void load(false);
  }, [agent, load]);

  // Escape dismisses inline apply confirmation
  useEffect(() => {
    if (!confirmApply) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setConfirmApply(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [confirmApply]);

  const blocks = useMemo(() => doc?.blocks ?? [], [doc]);
  const summary = doc?.summary ?? null;

  const statusCounts = useMemo(() => {
    let suppressed = 0;
    let edited = 0;
    let active = 0;
    for (const b of blocks) {
      if (b.status === "suppressed") suppressed++;
      else if (b.status === "edited") edited++;
      else active++;
    }
    return { all: blocks.length, suppressed, edited, active };
  }, [blocks]);

  const filteredBlocks = useMemo(() => {
    const q = deferredQuery.trim().toLowerCase();
    const out = blocks.filter((b) => {
      if (statusFilter !== "all" && b.status !== statusFilter) return false;
      if (!q) return true;
      return (
        b.title.toLowerCase().includes(q) ||
        b.id.toLowerCase().includes(q) ||
        b.category.toLowerCase().includes(q)
      );
    });
    out.sort((a, b) => {
      if (sortMode === "savings") {
        const diff = Math.abs(b.delta_tokens) - Math.abs(a.delta_tokens);
        if (diff !== 0) return diff;
        const tokDiff = b.tokens - a.tokens;
        if (tokDiff !== 0) return tokDiff;
        return a.id.localeCompare(b.id);
      }
      const tokDiff = b.tokens - a.tokens;
      if (tokDiff !== 0) return tokDiff;
      const diff = Math.abs(b.delta_tokens) - Math.abs(a.delta_tokens);
      if (diff !== 0) return diff;
      return a.id.localeCompare(b.id);
    });
    return out;
  }, [blocks, deferredQuery, statusFilter, sortMode]);

  const visibleBlocks = useMemo(
    () => (showAll || filteredBlocks.length <= INITIAL_CAP ? filteredBlocks : filteredBlocks.slice(0, INITIAL_CAP)),
    [filteredBlocks, showAll],
  );

  const handleSimulateFull = useCallback(() => {
    if (!onSimulateDelta || !summary) return;
    const saved = summary.tokens_saved ?? 0;
    onSimulateDelta(-saved, `${agent} agent-patcher savings`);
  }, [agent, onSimulateDelta, summary]);

  const handleSimulateBlock = useCallback(
    (block: PatcherPromptBlock) => {
      if (!onSimulateDelta) return;
      const isSuppressed = block.status === "suppressed";
      const delta = isSuppressed ? Math.abs(block.delta_tokens || block.tokens) : -block.tokens;
      const actionWord = isSuppressed ? "Re-enable" : "Suppress";
      onSimulateDelta(delta, `${actionWord} ${block.title || block.id}`);
    },
    [onSimulateDelta],
  );

  const handleToggleBlock = useCallback(
    async (block: PatcherPromptBlock) => {
      const targetAgent = agent;
      const epoch = agentEpochRef.current;
      const action: PatcherActionReq["action"] = block.status === "suppressed" ? "enable" : "suppress";
      setBusyIds((prev) => {
        const next = new Set(prev);
        next.add(block.id);
        return next;
      });
      setBanner(null);
      try {
        const updated = await api.patcherAction({ agent: targetAgent, action, target: block.id });
        if (!mountedRef.current || activeAgentRef.current !== targetAgent || agentEpochRef.current !== epoch) return;
        setDoc(updated);
        if (updated.error) {
          setBanner({ tone: "err", text: updated.error });
        } else {
          setBanner({
            tone: "ok",
            text: `${action === "suppress" ? "Suppressed" : "Enabled"} "${block.title || block.id}". Run Apply patches when ready to rebuild the patched binary.`,
          });
        }
      } catch (e) {
        if (!mountedRef.current || activeAgentRef.current !== targetAgent || agentEpochRef.current !== epoch) return;
        setBanner({ tone: "err", text: `Failed to ${action} ${block.id}: ${errMsg(e)}` });
      } finally {
        if (mountedRef.current && activeAgentRef.current === targetAgent && agentEpochRef.current === epoch) {
          setBusyIds((prev) => {
            const next = new Set(prev);
            next.delete(block.id);
            return next;
          });
        }
      }
    },
    [agent],
  );

  const handleConfirmApply = useCallback(async () => {
    if (applying) return;
    const targetAgent = agent;
    const epoch = agentEpochRef.current;
    setApplying(true);
    setConfirmApply(false);
    setBanner({ tone: "info", text: `Applying agent-patcher changes for ${displayAgent(targetAgent)}…` });
    try {
      const updated = await api.patcherAction({ agent: targetAgent, action: "apply" });
      if (!mountedRef.current || activeAgentRef.current !== targetAgent || agentEpochRef.current !== epoch) return;
      setDoc(updated);
      if (updated.error) {
        setBanner({ tone: "err", text: updated.error });
      } else {
        const saved = updated.summary?.tokens_saved;
        setBanner({
          tone: "ok",
          text:
            saved != null && saved > 0
              ? `Patches applied to ${displayAgent(targetAgent)} (${fmtTokens(saved)} prefix tokens saved).`
              : `Patches applied to ${displayAgent(targetAgent)}.`,
        });
      }
    } catch (e) {
      if (!mountedRef.current || activeAgentRef.current !== targetAgent || agentEpochRef.current !== epoch) return;
      setBanner({ tone: "err", text: `Apply patches failed: ${errMsg(e)}` });
    } finally {
      if (mountedRef.current && activeAgentRef.current === targetAgent && agentEpochRef.current === epoch) {
        setApplying(false);
      }
    }
  }, [agent, applying]);

  const rootClass = `pb${compact ? " pb-compact" : ""}`;

  // Initial loading skeleton
  if (loading) {
    return (
      <section className={rootClass} aria-label={`agent-patcher workbench for ${displayAgent(agent)}`} aria-busy="true">
        <div className="pb-card">
          <div className="pb-skel-wrap skel-grp">
            <div className="pb-skel-top">
              <div className="pb-skel-id">
                <span className="skel" style={{ width: 34, height: 34, borderRadius: 6 }} />
                <div style={{ display: "grid", gap: 6 }}>
                  <span className="skel" style={{ width: 160, height: 14 }} />
                  <span className="skel" style={{ width: 220, height: 11 }} />
                </div>
              </div>
              <span className="skel" style={{ width: 150, height: 28, borderRadius: 6 }} />
            </div>
            <span className="skel" style={{ width: "100%", height: 52, borderRadius: 6 }} />
            <div className="pb-skel-rows">
              {Array.from({ length: compact ? 4 : 6 }).map((_, i) => (
                <div key={i} className="pb-skel-row">
                  <span className="skel" style={{ width: 68, height: 20 }} />
                  <span className="skel" style={{ width: "74%", height: 13 }} />
                  <span className="skel" style={{ width: 48, height: 13, justifySelf: "end" }} />
                  <span className="skel" style={{ width: 54, height: 18, justifySelf: "end" }} />
                  <span className="skel" style={{ width: 96, height: 24, justifySelf: "end" }} />
                </div>
              ))}
            </div>
          </div>
        </div>
      </section>
    );
  }

  // Missing agent-patcher, unsupported agent, or fatal fetch error
  const emptyReason = fetchError ?? (doc && !summary && blocks.length === 0 ? doc.error : null);
  if (emptyReason || (!summary && blocks.length === 0)) {
    const missingBinary = emptyReason ? /not found|not installed|enoent/i.test(emptyReason) : false;
    return (
      <section className={rootClass} aria-label={`agent-patcher workbench for ${displayAgent(agent)}`}>
        <div className="pb-card">
          <div className="pb-empty">
            <div className="pb-empty-head">
              <div className="pb-empty-ident">
                <span className="pb-ico">
                  {missingBinary ? (
                    <BrandIcon kind="service" id="agent-patcher" name="Agent Patcher" size={compact ? 18 : 22} />
                  ) : (
                    <BrandIcon kind="agent" id={agent} name={displayAgent(agent)} size={compact ? 18 : 22} />
                  )}
                </span>
                <div>
                  <h3 className="pb-empty-title">
                    {missingBinary
                      ? "Agent Patcher not detected"
                      : `${displayAgent(agent)} prompt workbench unavailable`}
                  </h3>
                </div>
              </div>
              <button
                type="button"
                className="btn sm quiet"
                disabled={refreshing}
                aria-busy={refreshing || undefined}
                onClick={() => void load(true)}
              >
                <RefreshIcon spinning={refreshing} />
                Retry
              </button>
            </div>
            <p className="pb-empty-msg">
              {emptyReason ??
                `agent-patcher does not expose configurable prompt blocks for ${displayAgent(agent)} on this workstation.`}
            </p>
          </div>
        </div>
      </section>
    );
  }

  const badgeKind = summary ? stateKind(summary.state) : "stock";
  const hasFullSavings = (summary?.tokens_saved ?? 0) > 0;
  const anyRowBusy = busyIds.size > 0;

  return (
    <section className={rootClass} aria-label={`agent-patcher workbench for ${displayAgent(agent)}`}>
      <div className="pb-card">
        {/* 1. Live agent-patcher Summary Header */}
        <header className="pb-head">
          <div className="pb-head-top">
            <div className="pb-ident">
              <span className="pb-ico">
                <BrandIcon kind="agent" id={agent} name={displayAgent(agent)} size={compact ? 20 : 24} />
              </span>
              <div className="pb-ident-tx">
                <div className="pb-title-row">
                  <h3 className="pb-agent-name">{displayAgent(agent)}</h3>
                  <span className="pb-agent-id">{agent}</span>
                  <span className="pb-source-pill" title="Powered by agent-patcher">
                    <BrandIcon kind="service" id="agent-patcher" name="Agent Patcher" size={14} />
                    <span>Agent Patcher</span>
                  </span>
                  {summary && (
                    <span className={`pb-pill ${badgeKind}`}>
                      <i className="pb-pill-dot" aria-hidden="true" />
                      {stateLabel(summary.state)}
                    </span>
                  )}
                  {summary?.drift && (
                    <span className="pb-pill drift" title={`Drift detected: ${summary.drift}`}>
                      <i className="pb-pill-dot" aria-hidden="true" />
                      <span>Drift · {summary.drift}</span>
                    </span>
                  )}
                </div>
                {summary?.detail && (
                  <p className="pb-detail" title={summary.detail}>
                    {summary.detail}
                  </p>
                )}
              </div>
            </div>

            <div className="pb-actions">
              {onSimulateDelta && (
                <button
                  type="button"
                  className="btn sm"
                  disabled={!hasFullSavings}
                  title={
                    hasFullSavings
                      ? `Send -${fmtTokens(summary?.tokens_saved)} tok to Break-Even Simulator`
                      : "No prefix token savings recorded yet"
                  }
                  onClick={handleSimulateFull}
                >
                  <SimIcon />
                  Simulate full patch
                </button>
              )}

              {confirmApply ? (
                <div className="pb-confirm-grp" role="group" aria-label="Confirm apply patches">
                  <span className="pb-confirm-lbl">
                    <i className="pb-confirm-dot" aria-hidden="true" />
                    Rebuild binary?
                  </span>
                  <button
                    type="button"
                    className="btn sm attn"
                    disabled={applying}
                    aria-busy={applying || undefined}
                    onClick={() => void handleConfirmApply()}
                  >
                    {applying && <span className="pb-spin" aria-hidden="true" />}
                    Confirm apply
                  </button>
                  <button
                    type="button"
                    className="btn sm quiet"
                    disabled={applying}
                    onClick={() => setConfirmApply(false)}
                  >
                    Cancel
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="btn sm fill"
                  disabled={applying || anyRowBusy}
                  aria-busy={applying || undefined}
                  onClick={() => setConfirmApply(true)}
                >
                  {applying && <span className="pb-spin" aria-hidden="true" />}
                  {applying ? "Applying…" : "Apply patches"}
                </button>
              )}

              <button
                type="button"
                className="pb-icon-btn"
                title="Refresh agent-patcher state"
                aria-label="Refresh agent-patcher state"
                disabled={refreshing || applying}
                aria-busy={refreshing || undefined}
                onClick={() => void load(true)}
              >
                <RefreshIcon spinning={refreshing} />
              </button>
            </div>
          </div>

          {summary && <SummaryMeters summary={summary} blocks={blocks} />}
        </header>

        {/* Live Action / Server Feedback Banner */}
        {banner && (
          <div className={`pb-banner ${banner.tone}`} role="status" aria-live="polite">
            <span>{banner.text}</span>
            <button
              type="button"
              className="pb-banner-close"
              aria-label="Dismiss message"
              onClick={() => setBanner(null)}
            >
              ×
            </button>
          </div>
        )}

        {!banner && doc?.error && (
          <div className="pb-banner err" role="alert">
            <span>{doc.error}</span>
          </div>
        )}

        {/* 2. Interactive Prompt Blocks Workbench */}
        {blocks.length === 0 ? (
          <div className="pb-table-empty">
            No individual prompt blocks reported for {displayAgent(agent)}.
          </div>
        ) : (
          <>
            <div className="pb-toolbar">
              <div className="pb-search-wrap">
                <SearchIcon />
                <input
                  type="search"
                  className="pb-search"
                  value={query}
                  onChange={(e) => {
                    setQuery(e.target.value);
                    setShowAll(false);
                  }}
                  placeholder="Filter prompt blocks or categories…"
                  aria-label="Filter prompt blocks or categories"
                />
                {query ? (
                  <button
                    type="button"
                    className="pb-search-clear"
                    onClick={() => {
                      setQuery("");
                      setShowAll(false);
                    }}
                    aria-label="Clear filter"
                  >
                    Clear
                  </button>
                ) : (
                  <span className="pb-match-count" aria-hidden="true">
                    {filteredBlocks.length.toLocaleString()}
                  </span>
                )}
              </div>

              <div className="pb-seg-group" role="group" aria-label="Filter by status">
                {(
                  [
                    ["all", "All", statusCounts.all],
                    ["suppressed", "Suppressed", statusCounts.suppressed],
                    ["edited", "Edited", statusCounts.edited],
                    ["active", "Active", statusCounts.active],
                  ] as const
                ).map(([key, label, count]) => (
                  <button
                    key={key}
                    type="button"
                    className="pb-seg"
                    aria-pressed={statusFilter === key}
                    onClick={() => {
                      setStatusFilter(key);
                      setShowAll(false);
                    }}
                  >
                    {label}
                    <span>{count.toLocaleString()}</span>
                  </button>
                ))}
              </div>

              <div className="pb-seg-group" role="group" aria-label="Sort prompt blocks">
                <button
                  type="button"
                  className="pb-seg"
                  aria-pressed={sortMode === "savings"}
                  onClick={() => setSortMode("savings")}
                >
                  Largest savings
                </button>
                <button
                  type="button"
                  className="pb-seg"
                  aria-pressed={sortMode === "tokens"}
                  onClick={() => setSortMode("tokens")}
                >
                  Largest tokens
                </button>
              </div>
            </div>

            <div className="pb-table-scroll" role="table" aria-label="Prompt blocks">
              <div className="pb-thead" role="row">
                <span role="columnheader">Status</span>
                <span role="columnheader">Prompt Block</span>
                <span role="columnheader" className="pb-col-r">
                  Tokens
                </span>
                <span role="columnheader" className="pb-col-r">
                  Delta
                </span>
                <span role="columnheader" className="pb-col-r">
                  Actions
                </span>
              </div>

              {visibleBlocks.length === 0 ? (
                <div className="pb-table-empty">
                  No prompt blocks match the current filter.
                </div>
              ) : (
                <div className="pb-list" role="rowgroup">
                  {visibleBlocks.map((block) => (
                    <PromptBlockRow
                      key={block.id}
                      block={block}
                      busy={busyIds.has(block.id)}
                      disabled={applying}
                      canSimulate={Boolean(onSimulateDelta)}
                      onSimulate={handleSimulateBlock}
                      onToggle={handleToggleBlock}
                    />
                  ))}
                </div>
              )}
            </div>

            {filteredBlocks.length > INITIAL_CAP && (
              <footer className="pb-foot">
                <span>
                  Showing {visibleBlocks.length.toLocaleString()} of {filteredBlocks.length.toLocaleString()} matching
                  blocks
                </span>
                <button
                  type="button"
                  className="btn sm quiet"
                  onClick={() => setShowAll((prev) => !prev)}
                >
                  {showAll
                    ? `Show top ${INITIAL_CAP} blocks`
                    : `Show all ${filteredBlocks.length.toLocaleString()} blocks`}
                </button>
              </footer>
            )}
          </>
        )}
      </div>
    </section>
  );
}
