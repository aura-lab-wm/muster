import {
  memo,
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
  type JSX,
} from "react";
import { createPortal } from "react-dom";
import { api, forgetInflight } from "../../api/client";
import type {
  PatcherActionReq,
  PatcherAgentSummary,
  PatcherPromptBlock,
  PatcherPromptsDoc,
} from "../../api/types";
import { BrandIcon } from "../../components/BrandIcon";
import "../../styles/patcher.css";

export interface PatcherBridgeProps {
  agent: string;
  compact?: boolean;
  onSimulateDelta?: (deltaTokens: number, label: string) => void;
}

type StatusFilter = "all" | "suppressed" | "edited" | "active";
type SortMode = "savings" | "tokens";
type WorkbenchTab = "blocks" | "audit";
type DiffTab = "unified" | "live" | "base" | "stock";
type DiffBaseMode = "lobotomized" | "pristine";
type PatcherMacroKind = "strip-caps" | "strip-hedging" | "compact-whitespace";
type BannerState = { tone: "ok" | "err" | "info"; text: string } | null;

interface PatcherExtendedActionReq {
  agent: string;
  action:
    | PatcherActionReq["action"]
    | "macro"
    | "snapshot"
    | "restore";
  target?: string;
  macro?: PatcherMacroKind;
}

interface PatcherDiffDoc {
  agent: string;
  id: string;
  title: string;
  status: string;
  stock: string;
  base: string;
  live: string;
  unified_diff: string;
  placeholders: string[];
  missing_vars: string[];
}

interface PatcherAuditIssue {
  severity: string;
  code: string;
  block_id: string | null;
  message: string;
}

interface PatcherAuditDoc {
  agent: string;
  ok: boolean;
  bytes_live: number;
  byte_cap: number;
  over_cap: boolean;
  poison_count: number;
  issues: PatcherAuditIssue[];
}

interface PatcherSnapshotRow {
  id: string;
  created_at: string;
  note: string;
  bytes: number;
}

interface PatcherSnapshotsDoc {
  agent: string;
  snapshots: PatcherSnapshotRow[];
}

interface PatcherApiExtensions {
  patcherDiff?: (
    agent: string,
    target: string,
    base?: DiffBaseMode,
  ) => Promise<PatcherDiffDoc>;
  patcherAudit?: (agent: string) => Promise<PatcherAuditDoc>;
  patcherSnapshots?: (agent: string) => Promise<PatcherSnapshotsDoc>;
}

const API_BASE = "api/v1";
const enc = encodeURIComponent;

/**
 * Clean typed JSON fetch helper matching `web/src/api/client.ts` (same-origin
 * cookies + `X-Muster: 1` CSRF guard on POST) so PatcherBridge compiles cleanly
 * standalone and integrates seamlessly with WF1 endpoints.
 */
async function reqJson<T>(
  method: "GET" | "POST",
  path: string,
  body?: unknown,
): Promise<T> {
  if (method !== "GET") forgetInflight();
  const headers: Record<string, string> = { Accept: "application/json" };
  if (method !== "GET") headers["X-Muster"] = "1";
  if (body !== undefined) headers["Content-Type"] = "application/json";
  try {
    const res = await fetch(`${API_BASE}${path}`, {
      method,
      headers,
      credentials: "same-origin",
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!res.ok) {
      let msg = res.statusText || `HTTP ${res.status}`;
      try {
        const j = (await res.json()) as {
          error?: string;
          message?: string;
          reason?: string;
        };
        msg = j.error ?? j.message ?? j.reason ?? msg;
      } catch {
        /* keep statusText */
      }
      throw new Error(msg);
    }
    try {
      return (await res.json()) as T;
    } catch {
      return {} as T;
    }
  } finally {
    if (method !== "GET") forgetInflight();
  }
}

const apiExt = api as typeof api & PatcherApiExtensions;

function fetchPatcherDiff(
  agent: string,
  target: string,
  base: DiffBaseMode,
): Promise<PatcherDiffDoc> {
  if (typeof apiExt.patcherDiff === "function") {
    return apiExt.patcherDiff(agent, target, base);
  }
  return reqJson<PatcherDiffDoc>(
    "GET",
    `/patcher/diff?agent=${enc(agent)}&target=${enc(target)}&base=${enc(base)}`,
  );
}

function fetchPatcherAudit(agent: string): Promise<PatcherAuditDoc> {
  if (typeof apiExt.patcherAudit === "function") {
    return apiExt.patcherAudit(agent);
  }
  return reqJson<PatcherAuditDoc>("GET", `/patcher/audit?agent=${enc(agent)}`);
}

function fetchPatcherSnapshots(agent: string): Promise<PatcherSnapshotsDoc> {
  if (typeof apiExt.patcherSnapshots === "function") {
    return apiExt.patcherSnapshots(agent);
  }
  return reqJson<PatcherSnapshotsDoc>(
    "GET",
    `/patcher/snapshots?agent=${enc(agent)}`,
  );
}

function runExtendedPatcherAction(
  body: PatcherExtendedActionReq,
): Promise<PatcherPromptsDoc> {
  return api.patcherAction(body as PatcherActionReq);
}

const VIRTUAL_THRESHOLD = 80;
const DEFAULT_ROW_HEIGHT = 54;
const VIRTUAL_OVERSCAN = 12;

const MACROS: readonly {
  id: PatcherMacroKind;
  label: string;
  hint: string;
}[] = [
  {
    id: "strip-caps",
    label: "Strip CAPS",
    hint: "Remove shouting prefixes (CRITICAL/IMPORTANT/MUST) while protecting code blocks & ${VAR}",
  },
  {
    id: "strip-hedging",
    label: "Strip Hedging",
    hint: "Remove boilerplate AI politeness and hedging lines",
  },
  {
    id: "compact-whitespace",
    label: "Compact Whitespace",
    hint: "Collapse excessive blank lines, dividers, and trailing spaces",
  },
];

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
  return (
    AGENT_NAMES[key] ??
    (agent ? agent.slice(0, 1).toUpperCase() + agent.slice(1) : "Agent")
  );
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

function fmtTimestamp(iso: string): string {
  if (!iso) return "–";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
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

function severityKind(severity: string): "err" | "warn" | "info" {
  const s = severity.trim().toLowerCase();
  if (s === "error" || s === "critical" || s === "high" || s === "fail") {
    return "err";
  }
  if (s === "warn" || s === "warning" || s === "medium") return "warn";
  return "info";
}

function countLines(text: string): number {
  if (!text) return 0;
  return text.split("\n").length;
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

const DiffIcon = () => (
  <svg
    width="12"
    height="12"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.5"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M4.5 3.5v4M2.5 5.5h4" />
    <path d="M9.5 10.5h4" />
    <rect x="1.5" y="1.5" width="13" height="13" rx="2" />
  </svg>
);

const SparkIcon = () => (
  <svg
    width="12"
    height="12"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.5"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M8 2v2.5M8 11.5V14M2 8h2.5M11.5 8H14M4 4l1.7 1.7M10.3 10.3 12 12M12 4l-1.7 1.7M5.7 10.3 4 12" />
  </svg>
);

const ShieldIcon = () => (
  <svg
    width="13"
    height="13"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.5"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M8 1.8 13.2 4v3.8c0 3.1-2.2 5.4-5.2 6.4-3-1-5.2-3.3-5.2-6.4V4L8 1.8Z" />
  </svg>
);

const ClockIcon = () => (
  <svg
    width="13"
    height="13"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.5"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <circle cx="8" cy="8" r="5.8" />
    <path d="M8 4.8V8l2.2 1.5" />
  </svg>
);

const CopyIcon = () => (
  <svg
    width="12"
    height="12"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.5"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <rect x="5.5" y="5.5" width="8" height="8" rx="1.5" />
    <path d="M10.5 5.5V3.5A1.5 1.5 0 0 0 9 2H3.5A1.5 1.5 0 0 0 2 3.5V9a1.5 1.5 0 0 0 1.5 1.5h2" />
  </svg>
);

interface BlockRowProps {
  block: PatcherPromptBlock;
  busy: boolean;
  disabled: boolean;
  canSimulate: boolean;
  isSelected: boolean;
  onInspectDiff: (block: PatcherPromptBlock) => void;
  onSimulate: (block: PatcherPromptBlock) => void;
  onToggle: (block: PatcherPromptBlock) => void;
}

const PromptBlockRow = memo(function PromptBlockRow({
  block,
  busy,
  disabled,
  canSimulate,
  isSelected,
  onInspectDiff,
  onSimulate,
  onToggle,
}: BlockRowProps) {
  const isSuppressed = block.status === "suppressed";
  const statusText = isSuppressed
    ? "Suppressed"
    : block.status === "edited"
      ? "Edited"
      : "Active";
  const deltaClass =
    block.delta_tokens < 0
      ? "saved"
      : block.delta_tokens > 0
        ? "added"
        : "zero";
  const simDelta = isSuppressed
    ? Math.abs(block.delta_tokens || block.tokens)
    : -block.tokens;

  return (
    <div
      className={`pb-row${isSuppressed ? " is-suppressed" : ""}${isSelected ? " is-selected" : ""}`}
      role="row"
    >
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
          {block.category && (
            <span className="pb-cat-chip">{block.category}</span>
          )}
        </span>
      </div>

      <div
        className="pb-tok"
        role="cell"
        title={`${block.tokens.toLocaleString()} tokens`}
      >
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
        <button
          type="button"
          className="pb-rbtn diff"
          title={`Inspect 3-way diff for ${block.title || block.id}`}
          onClick={() => onInspectDiff(block)}
        >
          Diff
        </button>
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

function SummaryMeters({
  summary,
  blocks,
}: {
  summary: PatcherAgentSummary;
  blocks: PatcherPromptBlock[];
}) {
  const hasTokens =
    summary.tokens_stock != null &&
    summary.tokens_stock > 0 &&
    summary.tokens_live != null;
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
  const savedBarPct =
    stockTok > 0
      ? Math.min(100 - livePct, Math.max(0, (savedTok / stockTok) * 100))
      : 0;

  // Derive block counts from summary if provided, otherwise fall back to loaded blocks array
  const activeCount =
    summary.blocks_active ?? blocks.filter((b) => b.status === "active").length;
  const suppressedCount =
    summary.blocks_suppressed ??
    blocks.filter((b) => b.status === "suppressed").length;
  const editedCount =
    summary.blocks_edited ?? blocks.filter((b) => b.status === "edited").length;
  const hasBlockCounts =
    summary.blocks_total != null ||
    summary.blocks_active != null ||
    summary.blocks_suppressed != null ||
    summary.blocks_edited != null ||
    blocks.length > 0;

  const hasCap =
    summary.bytes_live != null &&
    summary.bytes_cap != null &&
    summary.bytes_cap > 0;
  const capRatio = hasCap ? (summary.bytes_live! / summary.bytes_cap!) * 100 : 0;
  const capOk =
    summary.cap_ok ?? (hasCap ? summary.bytes_live! <= summary.bytes_cap! : true);
  // Some harnesses (e.g. Claude Code JS bundle) report a reference cap without enforcing a fixed
  // byte ceiling (`cap_ok === true` even when `bytes_live > bytes_cap`). Surface that cleanly
  // instead of contradicting "571% used" with "Within cap".
  const capAdvisory = hasCap && capOk && summary.bytes_live! > summary.bytes_cap!;
  const capFillClass = !capOk ? "over" : !capAdvisory && capRatio >= 90 ? "near" : "";
  const capHeadroomBytes = hasCap ? summary.bytes_cap! - summary.bytes_live! : 0;
  const capScale = capAdvisory ? 1 : Math.min(1, Math.max(0, capRatio / 100));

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
                    · Saved {fmtTokens(savedTok)} (-
                    {Math.abs(savedPct).toFixed(1)}%)
                  </span>
                ) : grew ? (
                  <span className="pb-cap-headroom is-over">
                    · +{fmtTokens(growthTok)} tok (+{growthPct.toFixed(1)}%)
                  </span>
                ) : null}
              </span>
            ) : (
              <span className="pb-meter-readout">
                Token breakdown unavailable
              </span>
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
                <div
                  className="pb-split-live"
                  style={{ width: `${livePct}%` }}
                />
                {savedBarPct > 0 && (
                  <div
                    className="pb-split-saved"
                    style={{ width: `${savedBarPct}%` }}
                  />
                )}
              </div>
              <div className="pb-bar-props">
                <span className="is-live">Patched {rawLivePct.toFixed(1)}%</span>
                {savedTok > 0 ? (
                  <span className="is-saved">
                    Trimmed -{Math.abs(savedPct).toFixed(1)}%
                  </span>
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
                style={{ transform: `scaleX(${capScale})` }}
              />
            </div>
            <div className="pb-bar-props">
              <span className={`pb-cap-headroom${!capOk ? " is-over" : ""}`}>
                {capAdvisory
                  ? "No fixed byte ceiling"
                  : capOk
                    ? `${fmtBytes(Math.max(0, capHeadroomBytes))} headroom`
                    : `+${fmtBytes(Math.abs(capHeadroomBytes))} over cap`}
              </span>
              <span>{capAdvisory ? `${fmtBytes(summary.bytes_live)} live` : `${capRatio.toFixed(1)}% used`}</span>
            </div>
          </div>

          <div className="pb-cap-sub">
            <span>
              <b>{fmtBytes(summary.bytes_live)}</b> /{" "}
              {fmtBytes(summary.bytes_cap)}
            </span>
            <b>{capAdvisory ? "Dynamic harness" : capOk ? "Within cap" : "Trim required"}</b>
          </div>
        </div>
      )}
    </div>
  );
}

interface UnifiedDiffViewProps {
  unifiedDiff: string;
}

const UnifiedDiffView = memo(function UnifiedDiffView({
  unifiedDiff,
}: UnifiedDiffViewProps) {
  const lines = useMemo(
    () => (unifiedDiff ? unifiedDiff.split("\n") : []),
    [unifiedDiff],
  );

  if (lines.length === 0 || !unifiedDiff.trim()) {
    return (
      <div className="pb-diff-empty">
        No line differences between live prompt and selected base.
      </div>
    );
  }

  return (
    <div className="pb-diff-code" role="region" aria-label="Unified diff output">
      {lines.map((line, idx) => {
        let cls = "is-ctx";
        if (line.startsWith("+++") || line.startsWith("---")) cls = "is-meta";
        else if (line.startsWith("@@")) cls = "is-hunk";
        else if (line.startsWith("+")) cls = "is-add";
        else if (line.startsWith("-")) cls = "is-del";
        return (
          <div key={idx} className={`pb-diff-line ${cls}`}>
            <span className="pb-diff-ln" aria-hidden="true">
              {idx + 1}
            </span>
            <span className="pb-diff-tx">{line || " "}</span>
          </div>
        );
      })}
    </div>
  );
});

interface PlainCodeViewProps {
  text: string;
  emptyLabel: string;
  ariaLabel: string;
}

const PlainCodeView = memo(function PlainCodeView({
  text,
  emptyLabel,
  ariaLabel,
}: PlainCodeViewProps) {
  const lines = useMemo(() => (text ? text.split("\n") : []), [text]);

  if (!text) {
    return <div className="pb-diff-empty">{emptyLabel}</div>;
  }

  return (
    <div className="pb-diff-code" role="region" aria-label={ariaLabel}>
      {lines.map((line, idx) => (
        <div key={idx} className="pb-diff-line is-ctx">
          <span className="pb-diff-ln" aria-hidden="true">
            {idx + 1}
          </span>
          <span className="pb-diff-tx">{line || " "}</span>
        </div>
      ))}
    </div>
  );
});

interface DiffDrawerProps {
  agent: string;
  target: { id: string; title: string; status: string } | null;
  block: PatcherPromptBlock | null;
  diffDoc: PatcherDiffDoc | null;
  loading: boolean;
  error: string | null;
  baseMode: DiffBaseMode;
  activeTab: DiffTab;
  busy: boolean;
  disabled: boolean;
  canSimulate: boolean;
  onSelectTab: (tab: DiffTab) => void;
  onSelectBase: (base: DiffBaseMode) => void;
  onRetry: () => void;
  onClose: () => void;
  onSimulate: (block: PatcherPromptBlock) => void;
  onToggle: (block: PatcherPromptBlock) => void;
}

function DiffDrawer({
  agent,
  target,
  block,
  diffDoc,
  loading,
  error,
  baseMode,
  activeTab,
  busy,
  disabled,
  canSimulate,
  onSelectTab,
  onSelectBase,
  onRetry,
  onClose,
  onSimulate,
  onToggle,
}: DiffDrawerProps): JSX.Element | null {
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    setCopied(false);
  }, [target?.id, activeTab, baseMode]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    };
  }, []);

  if (!target) return null;

  const title = diffDoc?.title || target.title || target.id;
  const status = diffDoc?.status || block?.status || target.status || "active";
  const placeholders = diffDoc?.placeholders ?? [];
  const missingVars = diffDoc?.missing_vars ?? [];

  const activeCopyText = diffDoc
    ? activeTab === "unified"
      ? diffDoc.unified_diff
      : activeTab === "live"
        ? diffDoc.live
        : activeTab === "base"
          ? diffDoc.base
          : diffDoc.stock
    : "";

  const handleCopy = async () => {
    if (!activeCopyText) return;
    try {
      await navigator.clipboard.writeText(activeCopyText);
      setCopied(true);
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
      copyTimerRef.current = setTimeout(() => setCopied(false), 1800);
    } catch {
      /* clipboard unavailable in restricted contexts */
    }
  };

  const isSuppressed = status === "suppressed";
  const simDelta = block
    ? isSuppressed
      ? Math.abs(block.delta_tokens || block.tokens)
      : -block.tokens
    : 0;

  const drawerNode = (
    <div className="pb-drawer-root" role="presentation">
      <div
        className="pb-drawer-scrim"
        aria-hidden="true"
        onClick={onClose}
      />
      <aside
        className="pb-drawer"
        role="dialog"
        aria-modal="true"
        aria-label={`3-way diff for ${title}`}
      >
        <header className="pb-drawer-head">
          <div className="pb-drawer-title-wrap">
            <div className="pb-drawer-title-row">
              <span className={`pb-status ${status}`}>
                <i className="pb-status-dot" aria-hidden="true" />
                {stateLabel(status)}
              </span>
              <h4 className="pb-drawer-title" title={title}>
                {title}
              </h4>
            </div>
            <div className="pb-drawer-sub">
              <code className="pb-blk-id" title={target.id}>
                {target.id}
              </code>
              <span className="pb-drawer-agent-tag">{displayAgent(agent)}</span>
            </div>
          </div>

          <div className="pb-drawer-head-acts">
            <div
              className="pb-seg-group"
              role="group"
              aria-label="Diff base mode"
            >
              <button
                type="button"
                className="pb-seg"
                aria-pressed={baseMode === "lobotomized"}
                onClick={() => onSelectBase("lobotomized")}
              >
                Lean Base
              </button>
              <button
                type="button"
                className="pb-seg"
                aria-pressed={baseMode === "pristine"}
                onClick={() => onSelectBase("pristine")}
              >
                Pristine
              </button>
            </div>

            <button
              type="button"
              className="btn sm quiet"
              disabled={!activeCopyText}
              onClick={() => void handleCopy()}
              title="Copy current diff tab text"
            >
              <CopyIcon />
              {copied ? "Copied" : "Copy"}
            </button>

            <button
              type="button"
              className="pb-icon-btn"
              aria-label="Close diff drawer"
              title="Close (Esc)"
              onClick={onClose}
            >
              ×
            </button>
          </div>
        </header>

        {/* Placeholder safety chips & missing-var warning */}
        {diffDoc && (placeholders.length > 0 || missingVars.length > 0) && (
          <div className="pb-var-strip">
            {missingVars.length > 0 && (
              <div className="pb-var-warn" role="alert">
                <strong>Missing template vars:</strong>
                <div className="pb-var-chips">
                  {missingVars.map((v) => (
                    <code key={v} className="pb-var-chip is-missing">
                      {v}
                    </code>
                  ))}
                </div>
              </div>
            )}
            {placeholders.length > 0 && (
              <div className="pb-var-ok">
                <span className="pb-var-lbl">Placeholders</span>
                <div className="pb-var-chips">
                  {placeholders.map((v) => (
                    <code
                      key={v}
                      className={`pb-var-chip${missingVars.includes(v) ? " is-missing" : ""}`}
                    >
                      {v}
                    </code>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}

        {/* Drawer Tabs */}
        <div
          className="pb-drawer-tabs"
          role="tablist"
          aria-label="3-way diff views"
        >
          {(
            [
              ["unified", "Unified Diff", diffDoc ? countLines(diffDoc.unified_diff) : null],
              ["live", "Live", diffDoc ? countLines(diffDoc.live) : null],
              ["base", "Base", diffDoc ? countLines(diffDoc.base) : null],
              ["stock", "Stock", diffDoc ? countLines(diffDoc.stock) : null],
            ] as const
          ).map(([id, label, lines]) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={activeTab === id}
              className="pb-dtab"
              onClick={() => onSelectTab(id)}
            >
              {label}
              {lines != null && <span>{lines.toLocaleString()}</span>}
            </button>
          ))}
        </div>

        {/* Drawer Body */}
        <div className="pb-drawer-body">
          {loading ? (
            <div className="pb-drawer-loading" aria-busy="true">
              <span className="pb-spin" aria-hidden="true" />
              <span>Loading 3-way diff for {target.id}…</span>
            </div>
          ) : error ? (
            <div className="pb-panel-err" role="alert">
              <span>{error}</span>
              <button
                type="button"
                className="btn sm quiet"
                onClick={onRetry}
              >
                Retry
              </button>
            </div>
          ) : !diffDoc ? (
            <div className="pb-diff-empty">No diff payload available.</div>
          ) : activeTab === "unified" ? (
            <UnifiedDiffView unifiedDiff={diffDoc.unified_diff} />
          ) : activeTab === "live" ? (
            <PlainCodeView
              text={diffDoc.live}
              emptyLabel="Live override is empty (suppressed)."
              ariaLabel="Live prompt content"
            />
          ) : activeTab === "base" ? (
            <PlainCodeView
              text={diffDoc.base}
              emptyLabel="Base prompt is empty."
              ariaLabel="Base prompt content"
            />
          ) : (
            <PlainCodeView
              text={diffDoc.stock}
              emptyLabel="Stock prompt is empty."
              ariaLabel="Stock prompt content"
            />
          )}
        </div>

        {/* Drawer Footer */}
        <footer className="pb-drawer-foot">
          <span className="pb-drawer-hint">
            Esc to close · 3-way compare ({baseMode === "pristine" ? "Pristine Stock" : "Lean Base"} ↔ Live)
          </span>
          {block && (
            <div className="pb-drawer-foot-acts">
              {canSimulate && (
                <button
                  type="button"
                  className="pb-rbtn sim"
                  disabled={simDelta === 0}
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
          )}
        </footer>
      </aside>
    </div>
  );

  if (typeof document === "undefined") return drawerNode;
  const host = document.querySelector(".app") ?? document.body;
  return createPortal(drawerNode, host);
}

export function PatcherBridge({
  agent,
  compact = false,
  onSimulateDelta,
}: PatcherBridgeProps): JSX.Element {
  const [doc, setDoc] = useState<PatcherPromptsDoc | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [fetchError, setFetchError] = useState<string | null>(null);
  const [banner, setBanner] = useState<BannerState>(null);

  const [workbenchTab, setWorkbenchTab] = useState<WorkbenchTab>("blocks");
  const [query, setQuery] = useState("");
  const deferredQuery = useDeferredValue(query);
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [sortMode, setSortMode] = useState<SortMode>("savings");

  const [confirmApply, setConfirmApply] = useState(false);
  const [applying, setApplying] = useState(false);
  const [runningMacro, setRunningMacro] = useState<PatcherMacroKind | null>(
    null,
  );
  const [busyIds, setBusyIds] = useState<ReadonlySet<string>>(() => new Set());

  // 3-Way Diff Slide-Over Drawer state
  const [diffTarget, setDiffTarget] = useState<{
    id: string;
    title: string;
    status: string;
  } | null>(null);
  const [diffBaseMode, setDiffBaseMode] = useState<DiffBaseMode>("pristine");
  const [diffTab, setDiffTab] = useState<DiffTab>("unified");
  const [diffDoc, setDiffDoc] = useState<PatcherDiffDoc | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<string | null>(null);

  // Audit & Snapshots state
  const [auditDoc, setAuditDoc] = useState<PatcherAuditDoc | null>(null);
  const [auditLoading, setAuditLoading] = useState(false);
  const [auditError, setAuditError] = useState<string | null>(null);
  const [snapshotsDoc, setSnapshotsDoc] = useState<PatcherSnapshotsDoc | null>(
    null,
  );
  const [snapshotsLoading, setSnapshotsLoading] = useState(false);
  const [snapshotsError, setSnapshotsError] = useState<string | null>(null);
  const [creatingSnapshot, setCreatingSnapshot] = useState(false);
  const [confirmRestoreId, setConfirmRestoreId] = useState<string | null>(null);
  const [restoringId, setRestoringId] = useState<string | null>(null);

  // Smooth 60fps Virtual Window state
  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const scrollRafRef = useRef<number | null>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(440);
  const [rowHeight, setRowHeight] = useState(DEFAULT_ROW_HEIGHT);

  const reqSeqRef = useRef(0);
  const diffReqSeqRef = useRef(0);
  const auditReqSeqRef = useRef(0);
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
      if (scrollRafRef.current != null) {
        cancelAnimationFrame(scrollRafRef.current);
      }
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
        if (
          !mountedRef.current ||
          seq !== reqSeqRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setDoc(res);
      } catch (e) {
        if (
          !mountedRef.current ||
          seq !== reqSeqRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setFetchError(errMsg(e));
      } finally {
        if (
          mountedRef.current &&
          seq === reqSeqRef.current &&
          activeAgentRef.current === targetAgent &&
          agentEpochRef.current === epoch
        ) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [agent],
  );

  const loadAuditAndSnapshots = useCallback(async () => {
    const targetAgent = agent;
    const epoch = agentEpochRef.current;
    const seq = ++auditReqSeqRef.current;
    setAuditLoading(true);
    setSnapshotsLoading(true);
    setAuditError(null);
    setSnapshotsError(null);

    const [auditRes, snapRes] = await Promise.allSettled([
      fetchPatcherAudit(targetAgent),
      fetchPatcherSnapshots(targetAgent),
    ]);

    if (
      !mountedRef.current ||
      seq !== auditReqSeqRef.current ||
      activeAgentRef.current !== targetAgent ||
      agentEpochRef.current !== epoch
    ) {
      return;
    }

    if (auditRes.status === "fulfilled") {
      setAuditDoc(auditRes.value);
    } else {
      setAuditError(errMsg(auditRes.reason));
    }

    if (snapRes.status === "fulfilled") {
      setSnapshotsDoc(snapRes.value);
    } else {
      setSnapshotsError(errMsg(snapRes.reason));
    }

    setAuditLoading(false);
    setSnapshotsLoading(false);
  }, [agent]);

  const loadDiff = useCallback(
    async (blockId: string, base: DiffBaseMode) => {
      const targetAgent = agent;
      const epoch = agentEpochRef.current;
      const seq = ++diffReqSeqRef.current;
      setDiffLoading(true);
      setDiffError(null);
      try {
        const res = await fetchPatcherDiff(targetAgent, blockId, base);
        if (
          !mountedRef.current ||
          seq !== diffReqSeqRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setDiffDoc(res);
      } catch (e) {
        if (
          !mountedRef.current ||
          seq !== diffReqSeqRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setDiffDoc(null);
        setDiffError(errMsg(e));
      } finally {
        if (
          mountedRef.current &&
          seq === diffReqSeqRef.current &&
          activeAgentRef.current === targetAgent &&
          agentEpochRef.current === epoch
        ) {
          setDiffLoading(false);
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
    setWorkbenchTab("blocks");
    setQuery("");
    setStatusFilter("all");
    setScrollTop(0);
    setConfirmApply(false);
    setApplying(false);
    setRunningMacro(null);
    setBusyIds(new Set());
    setDiffTarget(null);
    setDiffDoc(null);
    setDiffError(null);
    setDiffLoading(false);
    setAuditDoc(null);
    setAuditError(null);
    setAuditLoading(false);
    setSnapshotsDoc(null);
    setSnapshotsError(null);
    setSnapshotsLoading(false);
    setCreatingSnapshot(false);
    setConfirmRestoreId(null);
    setRestoringId(null);
    void load(false);
  }, [agent, load]);

  // Lazy-fetch audit & snapshots whenever the user switches to the Audit & Snapshots view
  useEffect(() => {
    const needsAudit = !auditDoc && !auditError;
    const needsSnapshots = !snapshotsDoc && !snapshotsError;
    if (
      workbenchTab === "audit" &&
      !auditLoading &&
      !snapshotsLoading &&
      (needsAudit || needsSnapshots)
    ) {
      void loadAuditAndSnapshots();
    }
  }, [
    workbenchTab,
    auditDoc,
    auditError,
    snapshotsDoc,
    snapshotsError,
    auditLoading,
    snapshotsLoading,
    loadAuditAndSnapshots,
  ]);

  // Coordinated Escape handler: Diff Drawer > Restore Confirm > Apply Confirm
  useEffect(() => {
    if (!diffTarget && !confirmRestoreId && !confirmApply) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (diffTarget) {
        e.stopPropagation();
        setDiffTarget(null);
        return;
      }
      if (confirmRestoreId) {
        setConfirmRestoreId(null);
        return;
      }
      if (confirmApply) {
        setConfirmApply(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [diffTarget, confirmRestoreId, confirmApply]);

  const blocks = useMemo(() => doc?.blocks ?? [], [doc]);
  const summary = doc?.summary ?? null;

  const blockById = useMemo(() => {
    const map = new Map<string, PatcherPromptBlock>();
    for (const b of blocks) map.set(b.id, b);
    return map;
  }, [blocks]);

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

  // Reset scroll offset smoothly when filter/sort changes
  useEffect(() => {
    setScrollTop(0);
    if (scrollContainerRef.current) {
      scrollContainerRef.current.scrollTop = 0;
    }
  }, [deferredQuery, statusFilter, sortMode, agent, workbenchTab]);

  // Observe scroll viewport height & first row height for accurate 60fps windowing
  useEffect(() => {
    const scroller = scrollContainerRef.current;
    if (!scroller || workbenchTab !== "blocks") return;

    const measure = () => {
      const h = scroller.clientHeight;
      if (h > 80) setViewportHeight(h);
      const firstRow = listRef.current?.querySelector<HTMLElement>(".pb-row");
      if (firstRow) {
        const rh = Math.round(firstRow.getBoundingClientRect().height);
        if (rh >= 40 && rh <= 160) {
          setRowHeight((prev) => (Math.abs(prev - rh) >= 2 ? rh : prev));
        }
      }
    };

    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(scroller);
    return () => ro.disconnect();
  }, [workbenchTab, filteredBlocks.length, compact]);

  const handleTableScroll = useCallback(() => {
    if (scrollRafRef.current != null) return;
    scrollRafRef.current = requestAnimationFrame(() => {
      scrollRafRef.current = null;
      const scroller = scrollContainerRef.current;
      if (!scroller) return;
      setScrollTop(scroller.scrollTop);
    });
  }, []);

  const isVirtualized = filteredBlocks.length > VIRTUAL_THRESHOLD;
  const virtualWindow = useMemo(() => {
    const total = filteredBlocks.length;
    if (!isVirtualized) {
      return {
        startIdx: 0,
        endIdx: total,
        visibleFirst: total > 0 ? 1 : 0,
        visibleLast: total,
        topPad: 0,
        bottomPad: 0,
      };
    }
    const safeRowH = Math.max(40, rowHeight);
    const rawStart = Math.max(0, Math.floor(scrollTop / safeRowH));
    const visibleCount = Math.max(10, Math.ceil(viewportHeight / safeRowH));
    const startIdx = Math.max(0, rawStart - VIRTUAL_OVERSCAN);
    const endIdx = Math.min(total, rawStart + visibleCount + VIRTUAL_OVERSCAN);
    return {
      startIdx,
      endIdx,
      visibleFirst: Math.min(total, rawStart + 1),
      visibleLast: Math.min(total, rawStart + visibleCount),
      topPad: startIdx * safeRowH,
      bottomPad: Math.max(0, total - endIdx) * safeRowH,
    };
  }, [filteredBlocks.length, isVirtualized, rowHeight, scrollTop, viewportHeight]);

  const visibleBlocks = useMemo(
    () => filteredBlocks.slice(virtualWindow.startIdx, virtualWindow.endIdx),
    [filteredBlocks, virtualWindow.startIdx, virtualWindow.endIdx],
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
      const delta = isSuppressed
        ? Math.abs(block.delta_tokens || block.tokens)
        : -block.tokens;
      const actionWord = isSuppressed ? "Re-enable" : "Suppress";
      onSimulateDelta(delta, `${actionWord} ${block.title || block.id}`);
    },
    [onSimulateDelta],
  );

  const handleInspectDiff = useCallback(
    (block: PatcherPromptBlock) => {
      setDiffTarget({ id: block.id, title: block.title, status: block.status });
      setDiffTab("unified");
      void loadDiff(block.id, diffBaseMode);
    },
    [diffBaseMode, loadDiff],
  );

  const handleInspectBlockById = useCallback(
    (blockId: string) => {
      const existing = blockById.get(blockId);
      setDiffTarget({
        id: blockId,
        title: existing?.title || blockId,
        status: existing?.status || "active",
      });
      setDiffTab("unified");
      void loadDiff(blockId, diffBaseMode);
    },
    [blockById, diffBaseMode, loadDiff],
  );

  const handleSelectDiffBase = useCallback(
    (nextBase: DiffBaseMode) => {
      setDiffBaseMode(nextBase);
      if (diffTarget) {
        void loadDiff(diffTarget.id, nextBase);
      }
    },
    [diffTarget, loadDiff],
  );

  const handleToggleBlock = useCallback(
    async (block: PatcherPromptBlock) => {
      const targetAgent = agent;
      const epoch = agentEpochRef.current;
      const action: PatcherActionReq["action"] =
        block.status === "suppressed" ? "enable" : "suppress";
      setBusyIds((prev) => {
        const next = new Set(prev);
        next.add(block.id);
        return next;
      });
      setBanner(null);
      try {
        const updated = await api.patcherAction({
          agent: targetAgent,
          action,
          target: block.id,
        });
        if (
          !mountedRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setDoc(updated);
        setAuditDoc(null);
        if (diffTarget?.id === block.id) {
          void loadDiff(block.id, diffBaseMode);
        }
        if (updated.error) {
          setBanner({ tone: "err", text: updated.error });
        } else {
          setBanner({
            tone: "ok",
            text: `${action === "suppress" ? "Suppressed" : "Enabled"} "${block.title || block.id}". Run Apply patches when ready to rebuild the patched binary.`,
          });
        }
      } catch (e) {
        if (
          !mountedRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setBanner({
          tone: "err",
          text: `Failed to ${action} ${block.id}: ${errMsg(e)}`,
        });
      } finally {
        if (
          mountedRef.current &&
          activeAgentRef.current === targetAgent &&
          agentEpochRef.current === epoch
        ) {
          setBusyIds((prev) => {
            const next = new Set(prev);
            next.delete(block.id);
            return next;
          });
        }
      }
    },
    [agent, diffBaseMode, diffTarget?.id, loadDiff],
  );

  const handleRunMacro = useCallback(
    async (macroId: PatcherMacroKind, macroLabel: string) => {
      if (runningMacro || applying) return;
      const targetAgent = agent;
      const epoch = agentEpochRef.current;
      const prevLive = doc?.summary?.tokens_live ?? null;
      setRunningMacro(macroId);
      setBanner({
        tone: "info",
        text: `Applying "${macroLabel}" surgical macro across ${displayAgent(targetAgent)} prompts…`,
      });
      try {
        const updated = await runExtendedPatcherAction({
          agent: targetAgent,
          action: "macro",
          macro: macroId,
        });
        if (
          !mountedRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setDoc(updated);
        setAuditDoc(null);
        if (diffTarget) {
          void loadDiff(diffTarget.id, diffBaseMode);
        }
        if (updated.error) {
          setBanner({ tone: "err", text: updated.error });
        } else {
          const nextLive = updated.summary?.tokens_live ?? null;
          const delta =
            prevLive != null && nextLive != null ? nextLive - prevLive : null;
          const deltaText =
            delta != null && delta !== 0
              ? ` (${fmtSignedTokens(delta)} tok)`
              : "";
          setBanner({
            tone: "ok",
            text: `Applied "${macroLabel}" macro${deltaText}. Run Apply patches when ready to rebuild.`,
          });
        }
      } catch (e) {
        if (
          !mountedRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setBanner({
          tone: "err",
          text: `Macro "${macroLabel}" failed: ${errMsg(e)}`,
        });
      } finally {
        if (
          mountedRef.current &&
          activeAgentRef.current === targetAgent &&
          agentEpochRef.current === epoch
        ) {
          setRunningMacro(null);
        }
      }
    },
    [agent, applying, diffBaseMode, diffTarget, doc?.summary?.tokens_live, loadDiff, runningMacro],
  );

  const handleCreateSnapshot = useCallback(async () => {
    if (creatingSnapshot || applying || restoringId) return;
    const targetAgent = agent;
    const epoch = agentEpochRef.current;
    setCreatingSnapshot(true);
    setBanner({
      tone: "info",
      text: `Creating time-machine snapshot for ${displayAgent(targetAgent)}…`,
    });
    try {
      const updated = await runExtendedPatcherAction({
        agent: targetAgent,
        action: "snapshot",
      });
      if (
        !mountedRef.current ||
        activeAgentRef.current !== targetAgent ||
        agentEpochRef.current !== epoch
      ) {
        return;
      }
      if (updated && (updated.summary || (updated.blocks && updated.blocks.length > 0))) {
        setDoc(updated);
      }
      if (updated?.error) {
        setBanner({ tone: "err", text: updated.error });
      } else {
        setBanner({
          tone: "ok",
          text: `Snapshot captured for ${displayAgent(targetAgent)}.`,
        });
      }
      void loadAuditAndSnapshots();
    } catch (e) {
      if (
        !mountedRef.current ||
        activeAgentRef.current !== targetAgent ||
        agentEpochRef.current !== epoch
      ) {
        return;
      }
      setBanner({
        tone: "err",
        text: `Snapshot creation failed: ${errMsg(e)}`,
      });
    } finally {
      if (
        mountedRef.current &&
        activeAgentRef.current === targetAgent &&
        agentEpochRef.current === epoch
      ) {
        setCreatingSnapshot(false);
      }
    }
  }, [agent, applying, creatingSnapshot, loadAuditAndSnapshots, restoringId]);

  const handleConfirmRestore = useCallback(
    async (snapId: string) => {
      if (restoringId || applying) return;
      const targetAgent = agent;
      const epoch = agentEpochRef.current;
      setRestoringId(snapId);
      setConfirmRestoreId(null);
      setBanner({
        tone: "info",
        text: `Restoring snapshot "${snapId}" for ${displayAgent(targetAgent)}…`,
      });
      try {
        const updated = await runExtendedPatcherAction({
          agent: targetAgent,
          action: "restore",
          target: snapId,
        });
        if (
          !mountedRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setDoc(updated);
        if (updated.error) {
          setBanner({ tone: "err", text: updated.error });
        } else {
          setBanner({
            tone: "ok",
            text: `Restored snapshot "${snapId}" for ${displayAgent(targetAgent)}. Run Apply patches to rebuild.`,
          });
        }
        void loadAuditAndSnapshots();
      } catch (e) {
        if (
          !mountedRef.current ||
          activeAgentRef.current !== targetAgent ||
          agentEpochRef.current !== epoch
        ) {
          return;
        }
        setBanner({
          tone: "err",
          text: `Snapshot restore failed: ${errMsg(e)}`,
        });
      } finally {
        if (
          mountedRef.current &&
          activeAgentRef.current === targetAgent &&
          agentEpochRef.current === epoch
        ) {
          setRestoringId(null);
        }
      }
    },
    [agent, applying, loadAuditAndSnapshots, restoringId],
  );

  const handleConfirmApply = useCallback(async () => {
    if (applying) return;
    const targetAgent = agent;
    const epoch = agentEpochRef.current;
    setApplying(true);
    setConfirmApply(false);
    setBanner({
      tone: "info",
      text: `Applying agent-patcher changes for ${displayAgent(targetAgent)}…`,
    });
    try {
      const updated = await api.patcherAction({
        agent: targetAgent,
        action: "apply",
      });
      if (
        !mountedRef.current ||
        activeAgentRef.current !== targetAgent ||
        agentEpochRef.current !== epoch
      ) {
        return;
      }
      setDoc(updated);
      if (workbenchTab === "audit") {
        void loadAuditAndSnapshots();
      } else {
        setAuditDoc(null);
      }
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
      if (
        !mountedRef.current ||
        activeAgentRef.current !== targetAgent ||
        agentEpochRef.current !== epoch
      ) {
        return;
      }
      setBanner({ tone: "err", text: `Apply patches failed: ${errMsg(e)}` });
    } finally {
      if (
        mountedRef.current &&
        activeAgentRef.current === targetAgent &&
        agentEpochRef.current === epoch
      ) {
        setApplying(false);
      }
    }
  }, [agent, applying, loadAuditAndSnapshots, workbenchTab]);

  const handleRefreshAll = useCallback(() => {
    void load(true);
    if (workbenchTab === "audit") {
      void loadAuditAndSnapshots();
    }
  }, [load, loadAuditAndSnapshots, workbenchTab]);

  const rootClass = `pb${compact ? " pb-compact" : ""}`;

  // Initial loading skeleton
  if (loading) {
    return (
      <section
        className={rootClass}
        aria-label={`agent-patcher workbench for ${displayAgent(agent)}`}
        aria-busy="true"
      >
        <div className="pb-card">
          <div className="pb-skel-wrap skel-grp">
            <div className="pb-skel-top">
              <div className="pb-skel-id">
                <span
                  className="skel"
                  style={{ width: 34, height: 34, borderRadius: 6 }}
                />
                <div style={{ display: "grid", gap: 6 }}>
                  <span className="skel" style={{ width: 160, height: 14 }} />
                  <span className="skel" style={{ width: 220, height: 11 }} />
                </div>
              </div>
              <span
                className="skel"
                style={{ width: 150, height: 28, borderRadius: 6 }}
              />
            </div>
            <span
              className="skel"
              style={{ width: "100%", height: 52, borderRadius: 6 }}
            />
            <div className="pb-skel-rows">
              {Array.from({ length: compact ? 4 : 6 }).map((_, i) => (
                <div key={i} className="pb-skel-row">
                  <span className="skel" style={{ width: 68, height: 20 }} />
                  <span className="skel" style={{ width: "74%", height: 13 }} />
                  <span
                    className="skel"
                    style={{ width: 48, height: 13, justifySelf: "end" }}
                  />
                  <span
                    className="skel"
                    style={{ width: 54, height: 18, justifySelf: "end" }}
                  />
                  <span
                    className="skel"
                    style={{ width: 96, height: 24, justifySelf: "end" }}
                  />
                </div>
              ))}
            </div>
          </div>
        </div>
      </section>
    );
  }

  // Missing agent-patcher, unsupported agent, or fatal fetch error
  const emptyReason =
    fetchError ?? (doc && !summary && blocks.length === 0 ? doc.error : null);
  if (emptyReason || (!summary && blocks.length === 0)) {
    const missingBinary = emptyReason
      ? /not found|not installed|enoent/i.test(emptyReason)
      : false;
    return (
      <section
        className={rootClass}
        aria-label={`agent-patcher workbench for ${displayAgent(agent)}`}
      >
        <div className="pb-card">
          <div className="pb-empty">
            <div className="pb-empty-head">
              <div className="pb-empty-ident">
                <span className="pb-ico">
                  {missingBinary ? (
                    <BrandIcon
                      kind="service"
                      id="agent-patcher"
                      name="Agent Patcher"
                      size={compact ? 18 : 22}
                    />
                  ) : (
                    <BrandIcon
                      kind="agent"
                      id={agent}
                      name={displayAgent(agent)}
                      size={compact ? 18 : 22}
                    />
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
  const globalBusy = applying || runningMacro !== null || restoringId !== null;
  const auditIssues = auditDoc?.issues ?? [];
  const snapshots = snapshotsDoc?.snapshots ?? [];
  const drawerBlock = diffTarget ? (blockById.get(diffTarget.id) ?? null) : null;

  return (
    <section
      className={rootClass}
      aria-label={`agent-patcher workbench for ${displayAgent(agent)}`}
    >
      <div className="pb-card">
        {/* 1. Live agent-patcher Summary Header */}
        <header className="pb-head">
          <div className="pb-head-top">
            <div className="pb-ident">
              <span className="pb-ico">
                <BrandIcon
                  kind="agent"
                  id={agent}
                  name={displayAgent(agent)}
                  size={compact ? 20 : 24}
                />
              </span>
              <div className="pb-ident-tx">
                <div className="pb-title-row">
                  <h3 className="pb-agent-name">{displayAgent(agent)}</h3>
                  <span className="pb-agent-id">{agent}</span>
                  <span
                    className="pb-source-pill"
                    title="Powered by agent-patcher"
                  >
                    <BrandIcon
                      kind="service"
                      id="agent-patcher"
                      name="Agent Patcher"
                      size={14}
                    />
                    <span>Agent Patcher</span>
                  </span>
                  {summary && (
                    <span className={`pb-pill ${badgeKind}`}>
                      <i className="pb-pill-dot" aria-hidden="true" />
                      {stateLabel(summary.state)}
                    </span>
                  )}
                  {summary?.drift && (
                    <span
                      className="pb-pill drift"
                      title={`Drift detected: ${summary.drift}`}
                    >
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
                <div
                  className="pb-confirm-grp"
                  role="group"
                  aria-label="Confirm apply patches"
                >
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
                  disabled={globalBusy || anyRowBusy}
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
                disabled={refreshing || globalBusy}
                aria-busy={refreshing || undefined}
                onClick={handleRefreshAll}
              >
                <RefreshIcon spinning={refreshing} />
              </button>
            </div>
          </div>

          {summary && <SummaryMeters summary={summary} blocks={blocks} />}
        </header>

        {/* Workbench Mode Switch + Surgical Macros Strip */}
        <div className="pb-subbar">
          <div
            className="pb-seg-group pb-mode-switch"
            role="tablist"
            aria-label="Workbench view"
          >
            <button
              type="button"
              role="tab"
              aria-selected={workbenchTab === "blocks"}
              className="pb-seg"
              onClick={() => setWorkbenchTab("blocks")}
            >
              Blocks
              <span>{blocks.length.toLocaleString()}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={workbenchTab === "audit"}
              className="pb-seg"
              onClick={() => setWorkbenchTab("audit")}
            >
              Audit &amp; Snapshots
              {auditDoc ? (
                <span
                  className={
                    !auditDoc.ok || auditIssues.length > 0
                      ? "pb-seg-warn"
                      : "pb-seg-ok"
                  }
                >
                  {auditIssues.length > 0
                    ? `${auditIssues.length} !`
                    : `${snapshots.length}`}
                </span>
              ) : null}
            </button>
          </div>

          <div
            className="pb-macro-strip"
            role="group"
            aria-label="Surgical prompt macros"
          >
            <span className="pb-macro-lbl" title="Protects fenced code blocks & ${VAR} placeholders">
              <SparkIcon />
              <span>Macros</span>
            </span>
            {MACROS.map((m) => {
              const isRunning = runningMacro === m.id;
              return (
                <button
                  key={m.id}
                  type="button"
                  className="pb-macro-btn"
                  title={m.hint}
                  disabled={globalBusy || anyRowBusy || blocks.length === 0}
                  aria-busy={isRunning || undefined}
                  onClick={() => void handleRunMacro(m.id, m.label)}
                >
                  {isRunning && <span className="pb-spin" aria-hidden="true" />}
                  {m.label}
                </button>
              );
            })}
          </div>
        </div>

        {/* Live Action / Server Feedback Banner */}
        {banner && (
          <div
            className={`pb-banner ${banner.tone}`}
            role="status"
            aria-live="polite"
          >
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

        {/* 2. Active Workbench Surface: Blocks OR Audit & Snapshots */}
        {workbenchTab === "blocks" ? (
          <div className="pb-view-panel" key="blocks">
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
                      onChange={(e) => setQuery(e.target.value)}
                      placeholder="Filter prompt blocks or categories…"
                      aria-label="Filter prompt blocks or categories"
                    />
                    {query ? (
                      <button
                        type="button"
                        className="pb-search-clear"
                        onClick={() => setQuery("")}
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

                  <div
                    className="pb-seg-group"
                    role="group"
                    aria-label="Filter by status"
                  >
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
                        onClick={() => setStatusFilter(key)}
                      >
                        {label}
                        <span>{count.toLocaleString()}</span>
                      </button>
                    ))}
                  </div>

                  <div
                    className="pb-seg-group"
                    role="group"
                    aria-label="Sort prompt blocks"
                  >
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

                <div
                  ref={scrollContainerRef}
                  className="pb-table-scroll"
                  role="table"
                  aria-label="Prompt blocks"
                  onScroll={isVirtualized ? handleTableScroll : undefined}
                >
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

                  {filteredBlocks.length === 0 ? (
                    <div className="pb-table-empty">
                      No prompt blocks match the current filter.
                    </div>
                  ) : (
                    <div ref={listRef} className="pb-list" role="rowgroup">
                      {virtualWindow.topPad > 0 && (
                        <div
                          className="pb-virt-spacer"
                          style={{ height: virtualWindow.topPad }}
                          aria-hidden="true"
                        />
                      )}
                      {visibleBlocks.map((block) => (
                        <PromptBlockRow
                          key={block.id}
                          block={block}
                          busy={busyIds.has(block.id)}
                          disabled={globalBusy}
                          canSimulate={Boolean(onSimulateDelta)}
                          isSelected={diffTarget?.id === block.id}
                          onInspectDiff={handleInspectDiff}
                          onSimulate={handleSimulateBlock}
                          onToggle={handleToggleBlock}
                        />
                      ))}
                      {virtualWindow.bottomPad > 0 && (
                        <div
                          className="pb-virt-spacer"
                          style={{ height: virtualWindow.bottomPad }}
                          aria-hidden="true"
                        />
                      )}
                    </div>
                  )}
                </div>

                {isVirtualized && (
                  <footer className="pb-foot">
                    <span>
                      Showing{" "}
                      <strong>
                        {virtualWindow.visibleFirst.toLocaleString()}–
                        {virtualWindow.visibleLast.toLocaleString()}
                      </strong>{" "}
                      of{" "}
                      <strong>{filteredBlocks.length.toLocaleString()}</strong>{" "}
                      matching blocks
                    </span>
                    <div className="pb-foot-right">
                      <span className="pb-virt-pill">
                        Windowed · {visibleBlocks.length} mounted
                      </span>
                      {virtualWindow.visibleFirst > 1 && (
                        <button
                          type="button"
                          className="btn sm quiet"
                          onClick={() => {
                            setScrollTop(0);
                            if (scrollContainerRef.current) {
                              scrollContainerRef.current.scrollTop = 0;
                            }
                          }}
                        >
                          Top
                        </button>
                      )}
                    </div>
                  </footer>
                )}
              </>
            )}
          </div>
        ) : (
          <div className="pb-view-panel pb-audit-grid" key="audit">
            {/* Left / Top: Live Prompt & Harness Auditor */}
            <div className="pb-subcard">
              <div className="pb-subcard-head">
                <div className="pb-subcard-title-wrap">
                  <ShieldIcon />
                  <h4 className="pb-subcard-title">Harness Safety Audit</h4>
                  {auditDoc && (
                    <span
                      className={`pb-cap-badge ${auditDoc.ok ? "ok" : "over"}`}
                    >
                      <i className="pb-cap-dot" aria-hidden="true" />
                      {auditDoc.ok ? "PASS" : "ISSUES"}
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  className="btn sm quiet"
                  disabled={auditLoading}
                  aria-busy={auditLoading || undefined}
                  onClick={() => void loadAuditAndSnapshots()}
                >
                  <RefreshIcon spinning={auditLoading} />
                  Re-audit
                </button>
              </div>

              {auditLoading && !auditDoc ? (
                <div className="pb-drawer-loading" aria-busy="true">
                  <span className="pb-spin" aria-hidden="true" />
                  <span>Auditing byte cap, escape poison &amp; placeholders…</span>
                </div>
              ) : auditError ? (
                <div className="pb-panel-err" role="alert">
                  <span>{auditError}</span>
                  <button
                    type="button"
                    className="btn sm quiet"
                    onClick={() => void loadAuditAndSnapshots()}
                  >
                    Retry
                  </button>
                </div>
              ) : auditDoc ? (
                <>
                  <div className="pb-audit-kpis">
                    <div className="pb-audit-kpi">
                      <span className="pb-meter-k">Byte Budget</span>
                      <strong
                        className={auditDoc.over_cap ? "is-err" : undefined}
                      >
                        {fmtBytes(auditDoc.bytes_live)} /{" "}
                        {fmtBytes(auditDoc.byte_cap)}
                      </strong>
                      <span className="pb-audit-kpi-sub">
                        {auditDoc.over_cap ? "Exceeds cap" : "Within cap"}
                      </span>
                    </div>
                    <div className="pb-audit-kpi">
                      <span className="pb-meter-k">Escape Poison</span>
                      <strong
                        className={
                          auditDoc.poison_count > 0 ? "is-err" : "is-ok"
                        }
                      >
                        {auditDoc.poison_count.toLocaleString()}
                      </strong>
                      <span className="pb-audit-kpi-sub">
                        {auditDoc.poison_count === 0
                          ? "Clean escapes"
                          : "Double-escaped seqs"}
                      </span>
                    </div>
                    <div className="pb-audit-kpi">
                      <span className="pb-meter-k">Findings</span>
                      <strong
                        className={
                          auditIssues.length > 0 ? "is-warn" : "is-ok"
                        }
                      >
                        {auditIssues.length.toLocaleString()}
                      </strong>
                      <span className="pb-audit-kpi-sub">
                        {auditIssues.length === 0
                          ? "Zero violations"
                          : "Needs review"}
                      </span>
                    </div>
                  </div>

                  {auditIssues.length === 0 ? (
                    <div className="pb-audit-clean">
                      All byte-cap, escape-poison, and {"${VAR}"} placeholder
                      checks passed for {displayAgent(agent)}.
                    </div>
                  ) : (
                    <ul className="pb-issue-list">
                      {auditIssues.map((issue, idx) => {
                        const sev = severityKind(issue.severity);
                        return (
                          <li
                            key={`${issue.code}-${issue.block_id ?? idx}-${idx}`}
                            className={`pb-issue-item is-${sev}`}
                          >
                            <div className="pb-issue-top">
                              <span className={`pb-sev-badge is-${sev}`}>
                                {issue.severity || "warn"}
                              </span>
                              <code className="pb-issue-code">{issue.code}</code>
                              {issue.block_id && (
                                <button
                                  type="button"
                                  className="pb-issue-blk-btn"
                                  title={`Open 3-way diff for ${issue.block_id}`}
                                  onClick={() =>
                                    handleInspectBlockById(issue.block_id!)
                                  }
                                >
                                  <DiffIcon />
                                  <span>{issue.block_id}</span>
                                </button>
                              )}
                            </div>
                            <p className="pb-issue-msg">{issue.message}</p>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </>
              ) : (
                <div className="pb-table-empty">No audit report loaded.</div>
              )}
            </div>

            {/* Right / Bottom: Per-Agent Time-Machine Snapshots */}
            <div className="pb-subcard">
              <div className="pb-subcard-head">
                <div className="pb-subcard-title-wrap">
                  <ClockIcon />
                  <h4 className="pb-subcard-title">Time-Machine Snapshots</h4>
                  <span className="pb-agent-id">
                    {snapshots.length.toLocaleString()}
                  </span>
                </div>
                <button
                  type="button"
                  className="btn sm fill"
                  disabled={creatingSnapshot || globalBusy}
                  aria-busy={creatingSnapshot || undefined}
                  onClick={() => void handleCreateSnapshot()}
                >
                  {creatingSnapshot && (
                    <span className="pb-spin" aria-hidden="true" />
                  )}
                  {creatingSnapshot ? "Saving…" : "Create Snapshot"}
                </button>
              </div>

              {snapshotsLoading && !snapshotsDoc ? (
                <div className="pb-drawer-loading" aria-busy="true">
                  <span className="pb-spin" aria-hidden="true" />
                  <span>Loading snapshots…</span>
                </div>
              ) : snapshotsError ? (
                <div className="pb-panel-err" role="alert">
                  <span>{snapshotsError}</span>
                  <button
                    type="button"
                    className="btn sm quiet"
                    onClick={() => void loadAuditAndSnapshots()}
                  >
                    Retry
                  </button>
                </div>
              ) : snapshots.length === 0 ? (
                <div className="pb-table-empty">
                  No snapshots recorded for {displayAgent(agent)} yet. Capture
                  one before bulk edits or macros.
                </div>
              ) : (
                <ul className="pb-snap-list">
                  {snapshots.map((snap) => {
                    const isConfirming = confirmRestoreId === snap.id;
                    const isRestoring = restoringId === snap.id;
                    return (
                      <li key={snap.id} className="pb-snap-row">
                        <div className="pb-snap-main">
                          <div className="pb-snap-id-row">
                            <code className="pb-snap-id" title={snap.id}>
                              {snap.id}
                            </code>
                            <span className="pb-snap-bytes">
                              {fmtBytes(snap.bytes)}
                            </span>
                          </div>
                          <div className="pb-snap-meta">
                            <span>{fmtTimestamp(snap.created_at)}</span>
                            {snap.note && (
                              <span className="pb-snap-note" title={snap.note}>
                                · {snap.note}
                              </span>
                            )}
                          </div>
                        </div>

                        <div className="pb-snap-acts">
                          {isConfirming ? (
                            <div
                              className="pb-confirm-grp"
                              role="group"
                              aria-label={`Confirm restore snapshot ${snap.id}`}
                            >
                              <span className="pb-confirm-lbl">
                                <i
                                  className="pb-confirm-dot"
                                  aria-hidden="true"
                                />
                                Restore?
                              </span>
                              <button
                                type="button"
                                className="btn sm attn"
                                disabled={globalBusy}
                                onClick={() =>
                                  void handleConfirmRestore(snap.id)
                                }
                              >
                                Confirm
                              </button>
                              <button
                                type="button"
                                className="btn sm quiet"
                                onClick={() => setConfirmRestoreId(null)}
                              >
                                Cancel
                              </button>
                            </div>
                          ) : (
                            <button
                              type="button"
                              className="pb-rbtn suppress"
                              disabled={globalBusy || creatingSnapshot}
                              aria-busy={isRestoring || undefined}
                              onClick={() => setConfirmRestoreId(snap.id)}
                            >
                              {isRestoring && (
                                <span className="pb-spin" aria-hidden="true" />
                              )}
                              {isRestoring ? "Restoring…" : "Restore"}
                            </button>
                          )}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>
          </div>
        )}
      </div>

      {/* 3-Way Diff Slide-Over Drawer */}
      <DiffDrawer
        agent={agent}
        target={diffTarget}
        block={drawerBlock}
        diffDoc={diffDoc}
        loading={diffLoading}
        error={diffError}
        baseMode={diffBaseMode}
        activeTab={diffTab}
        busy={drawerBlock ? busyIds.has(drawerBlock.id) : false}
        disabled={globalBusy}
        canSimulate={Boolean(onSimulateDelta)}
        onSelectTab={setDiffTab}
        onSelectBase={handleSelectDiffBase}
        onRetry={() => {
          if (diffTarget) void loadDiff(diffTarget.id, diffBaseMode);
        }}
        onClose={() => setDiffTarget(null)}
        onSimulate={handleSimulateBlock}
        onToggle={handleToggleBlock}
      />
    </section>
  );
}
