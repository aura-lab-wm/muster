import { useEffect, useRef, useState, type ReactNode } from "react";
import { api } from "../api/client";
import type { DoctorAgent } from "../api/types";
import { BrandIcon } from "../components/BrandIcon";
import { PageHead, Page } from "../components/PageHead";
import { PerfPanel } from "../components/PerfPanel";
import { DoctorSkeleton } from "../components/Skeletons";
import { Button, ErrorLine, Rich } from "../components/ui";
import { agentDisplay, driverLabel } from "../format";
import { useDoctor } from "../api/queries";
import { useStore } from "../state/store";
import { uncheckedWord } from "../state/accounts";

type CheckStatus = "ok" | "warn" | "fail";

function StatusIcon({ status, size = 14 }: { status: CheckStatus; size?: number }) {
  if (status === "ok") {
    return (
      <svg width={size} height={size} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.75" aria-hidden="true">
        <circle cx="8" cy="8" r="6.25" />
        <path d="M5.2 8.2 7.1 10.1 10.9 6.1" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    );
  }
  if (status === "warn") {
    return (
      <svg width={size} height={size} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.65" aria-hidden="true">
        <path d="M8 2.1 14.3 13.1H1.7L8 2.1Z" strokeLinejoin="round" />
        <path d="M8 6.2v3.3" strokeLinecap="round" />
        <circle cx="8" cy="11.4" r=".7" fill="currentColor" stroke="none" />
      </svg>
    );
  }
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.75" aria-hidden="true">
      <circle cx="8" cy="8" r="6.25" />
      <path d="M5.8 5.8 10.2 10.2M10.2 5.8 5.8 10.2" strokeLinecap="round" />
    </svg>
  );
}

function StatusBadge({ status, label }: { status: CheckStatus; label?: string }) {
  const text = label ?? (status === "ok" ? "OK" : status === "warn" ? "Warn" : "Fail");
  return (
    <span className={`dr-verdict ${status}`}>
      <StatusIcon status={status} size={13} />
      <span>{text}</span>
    </span>
  );
}

function extractFixCommand(fix: string): string | null {
  const fenced = fix.match(/```[A-Za-z0-9_+-]*\n([\s\S]*?)```/);
  if (fenced && fenced[1].trim()) return fenced[1].trim();
  const inline = fix.match(/`([^`\n]+)`/);
  if (inline && inline[1].trim()) return inline[1].trim();
  return null;
}

function FixBox({ fix }: { fix: string }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), []);

  const fixLine = fix.replace(/^([A-Z])([a-z])/, (_, a, b) => a.toLowerCase() + b);
  const cmd = extractFixCommand(fix);

  const copyCmd = () => {
    if (!cmd) return;
    const done = () => {
      setCopied(true);
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => setCopied(false), 1800);
    };
    if (navigator.clipboard?.writeText) {
      navigator.clipboard.writeText(cmd).then(done).catch(() => undefined);
    }
  };

  return (
    <div className="dr-fix">
      <span className="dr-fix-copy"><b>To fix:</b> <Rich text={fixLine} /></span>
      {cmd && (
        <div className="dr-cmd-bar">
          <code className="dr-cmd-code">{cmd}</code>
          <button
            type="button"
            className={`dr-copy${copied ? " copied" : ""}`}
            onClick={copyCmd}
            aria-label={`Copy command: ${cmd}`}
          >
            {copied ? (
              <>
                <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
                  <path d="M3.5 8.5 6.5 11.5 12.5 4.8" strokeLinecap="round" strokeLinejoin="round" />
                </svg>
                Copied
              </>
            ) : (
              <>
                <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
                  <rect x="5.5" y="5.5" width="8" height="8" rx="1.5" />
                  <path d="M10.5 3.5H4a1.5 1.5 0 0 0-1.5 1.5v6.5" strokeLinecap="round" />
                </svg>
                Copy
              </>
            )}
          </button>
        </div>
      )}
    </div>
  );
}

function Check({
  status,
  label,
  detail,
  headline,
  fix,
  recheck,
  checking,
  verdict,
}: {
  status: CheckStatus;
  verdict?: string;
  label: ReactNode;
  detail?: ReactNode;
  headline?: string;
  fix?: string | null;
  recheck?: () => void;
  checking?: boolean;
}) {
  const isBad = status !== "ok";
  return (
    <div className={`dr-rw ${status}${isBad ? " bad" : ""}`}>
      <StatusBadge status={status} label={verdict} />
      <div className="dr-nm">{label}</div>
      <div className="dr-det">
        {headline && <span className="b">{headline}</span>}
        {detail && <div className="dr-det-line">{detail}</div>}
        {fix && <FixBox fix={fix} />}
      </div>
      {isBad && recheck ? (
        <Button size="sm" className="dr-again" onClick={recheck} disabled={checking} aria-busy={checking || undefined}>
          {checking ? "Checking…" : "Run the check again"}
        </Button>
      ) : (
        <span className="dr-act-slot" aria-hidden="true" />
      )}
    </div>
  );
}

const SERVICE: Record<string, string> = { hub: "Hub", meter_front_door: "Meter front door" };
const val = (v: unknown): string => (v == null ? "–" : typeof v === "string" ? v : typeof v === "object" ? JSON.stringify(v, null, 1) : String(v));

function hasDrift(d: unknown): boolean {
  if (d == null || d === false) return false;
  if (Array.isArray(d)) return d.length > 0;
  if (typeof d === "object") return Object.keys(d as object).length > 0;
  return Boolean(d);
}

function Head({ children, right, tone }: { children: string; right?: string; tone?: CheckStatus }) {
  return (
    <div className={`lbl dr-head${tone && tone !== "ok" ? ` ${tone} bad` : ""}`}>
      <span>{children}</span>
      {right && <span className="r">{right}</span>}
    </div>
  );
}

export function DoctorScreen() {
  const [tab, setTab] = useState<"health" | "perf">("health");
  // "Run the check again" also asks each agent for the models it offers (read on the next load only).
  const again = useRef(false);
  // shared with Start and the fetch-ahead: a visit soon after either paints at once and asks nothing
  const { data: d, error, refreshing, answers, reload } = useDoctor(() => {
    const r = again.current;
    again.current = false;
    return api.doctor(r);
  });
  const { agents } = useStore();
  // "Run the check again" shows Checking… until a fresh answer (or an error, or 8 s) arrives, and cannot be pressed twice.
  const [checking, setChecking] = useState(false);
  // every answer ends it, also one with the same content as before (the cache then keeps the same object)
  useEffect(() => { setChecking(false); }, [d, error, answers]);
  useEffect(() => {
    if (!checking) return;
    const t = setTimeout(() => setChecking(false), 8000);
    return () => clearTimeout(t);
  }, [checking]);

  const recheck = () => {
    if (!checking) {
      setChecking(true);
      again.current = true;
      reload();
    }
  };

  const isReady = (a: DoctorAgent) => a.ready ?? (a.binary_found && a.headless_resolved && a.start_allowed);
  const agentStatus = (a: DoctorAgent): CheckStatus => {
    if (!isReady(a)) return "fail";
    if (hasDrift(a.drift) || /drift/i.test(a.patch?.state ?? "")) return "warn";
    return "ok";
  };

  const svcRows = d
    ? Object.entries(d.services).map(([key, s]) => {
        const status: CheckStatus = !s.reachable ? "fail" : s.healthy === false ? "warn" : "ok";
        return { key, status, s };
      })
    : [];
  // agent-patcher, the hub and the meter are optional companion tools: the server lists a service
  // only when its tool is installed, and a patcher that is not installed is no check at all
  const patcherShown = !!d && d.agent_patcher.found !== false;
  const patcherStatus: CheckStatus = !d
    ? "ok"
    : d.agent_patcher.error
      ? "fail"
      : d.agent_patcher.drift.length > 0
        ? "warn"
        : "ok";

  const driftedAgents = d
    ? d.agent_patcher.drift.filter((x): x is string => typeof x === "string" && /^[a-z0-9_-]+$/i.test(x))
    : [];
  const driftedNames = driftedAgents.map((id) => agentDisplay(id, agents.find((x) => x.name === id)?.display));
  const driftedCount = d ? d.agent_patcher.drift.length : 0;
  const patcherFix = !d
    ? null
    : d.agent_patcher.error
      ? "Install `agent-patcher` on PATH, then run the check again."
      : driftedAgents.length > 0
        ? `Run \`${driftedAgents.map((id) => `agent-patcher patch ${id}`).join(" && ")}\` to re-apply patches, then run the check again.`
        : driftedCount > 0
          ? "Run `agent-patcher status` to inspect patch drift, then re-apply patches and run the check again."
          : null;

  const agentRows = d ? d.agents.map((a) => ({ a, status: agentStatus(a) })) : [];
  const allStatuses: CheckStatus[] = [
    ...svcRows.map((x) => x.status),
    ...(patcherShown ? [patcherStatus] : []),
    ...agentRows.map((x) => x.status),
  ];

  const passCount = allStatuses.filter((s) => s === "ok").length;
  const warnCount = allStatuses.filter((s) => s === "warn").length;
  const failCount = allStatuses.filter((s) => s === "fail").length;

  const readyCount = d ? d.agents.filter(isReady).length : 0;
  const agentFails = d ? d.agents.length - readyCount : 0;
  const svcPass = svcRows.filter((x) => x.status === "ok").length + (patcherShown && patcherStatus === "ok" ? 1 : 0);
  const svcTotal = svcRows.length + (patcherShown ? 1 : 0);
  const svcTone: CheckStatus = svcRows.some((x) => x.status === "fail") || (patcherShown && patcherStatus === "fail")
    ? "fail"
    : svcRows.some((x) => x.status === "warn") || (patcherShown && patcherStatus === "warn")
      ? "warn"
      : "ok";
  const checkedParts = [svcRows.length > 0 ? "services" : null, patcherShown ? "Agent Patcher" : null, d ? `${d.agents.length} coding agents` : null].filter(
    (x): x is string => x !== null,
  );
  const checkedAcross = checkedParts.length < 3 ? checkedParts.join(" and ") : `${checkedParts.slice(0, -1).join(", ")}, and ${checkedParts[checkedParts.length - 1]}`;
  const agentsTone: CheckStatus = agentFails > 0 ? "fail" : agentRows.some((x) => x.status === "warn") ? "warn" : "ok";
  const overallTone: CheckStatus = failCount > 0 ? "fail" : warnCount > 0 ? "warn" : "ok";

  return (
    <Page refreshing={refreshing}>
      <PageHead
        className="ph-doctor"
        label={
          tab === "health"
            ? "System Diagnostics · services, binaries and headless handshakes"
            : "Performance Lab · Partita and agent-patcher latency over time"
        }
        title={tab === "health" ? "Is everything" : "How fast is"}
        accent={tab === "health" ? "healthy" : "the stack"}
        under={
          <div className="dr-mode-bar">
            <div role="tablist" aria-label="Doctor view" className="dr-seg" data-active={tab}>
              <span className="dr-seg-thumb" aria-hidden="true" />
              <button
                type="button"
                role="tab"
                id="dr-tab-health"
                aria-selected={tab === "health"}
                aria-controls="dr-panel-health"
                className={tab === "health" ? "on" : undefined}
                onClick={() => setTab("health")}
              >
                <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.65" aria-hidden="true">
                  <path d="M2 8.5h2.7l1.8-4.5 2.6 8 1.9-3.5H14" strokeLinecap="round" strokeLinejoin="round" />
                </svg>
                Health
              </button>
              <button
                type="button"
                role="tab"
                id="dr-tab-perf"
                aria-selected={tab === "perf"}
                aria-controls="dr-panel-perf"
                className={tab === "perf" ? "on" : undefined}
                onClick={() => setTab("perf")}
              >
                <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.65" aria-hidden="true">
                  <path d="M2.5 11.5a5.5 5.5 0 1 1 11 0" strokeLinecap="round" />
                  <path d="M8 10.5 11 6.5" strokeLinecap="round" />
                  <circle cx="8" cy="10.5" r="1.15" fill="currentColor" stroke="none" />
                </svg>
                Performance
              </button>
            </div>
          </div>
        }
        stats={[
          { v: d ? String(d.summary.agents_total) : "–", l: "Agents" },
          { v: d ? String(readyCount) : "–", l: "Ready to start" },
          { v: d ? String(failCount) : "–", l: "Needs attention", attn: failCount > 0 },
        ]}
      />
      <div className="dr-page">
        {tab === "perf" ? (
          <div id="dr-panel-perf" role="tabpanel" aria-labelledby="dr-tab-perf" className="dr-panel-enter">
            <PerfPanel />
          </div>
        ) : (
          <div id="dr-panel-health" role="tabpanel" aria-labelledby="dr-tab-health" className="dr-health-panel">
            {error && <ErrorLine error={`The checks could not be run: ${error}`} />}
            {!d && !error && <DoctorSkeleton />}
            {d && (
              <>
            <section className={`dr-banner ${overallTone}`} aria-label="Overall health">
              <div className="dr-banner-lead">
                <span className={`dr-banner-icon ${overallTone}`} aria-hidden="true">
                  <StatusIcon status={overallTone} size={20} />
                </span>
                <div className="dr-banner-text">
                  <h2>
                    {overallTone === "ok"
                      ? "All systems operational"
                      : overallTone === "warn"
                        ? `Healthy with ${warnCount} ${warnCount === 1 ? "warning" : "warnings"}`
                        : `${failCount} ${failCount === 1 ? "issue needs" : "issues need"} attention`}
                  </h2>
                  <p>
                    {overallTone === "ok"
                      ? `All ${allStatuses.length} diagnostic checks passed across ${checkedAcross}.`
                      : `${passCount} passed · ${warnCount} ${warnCount === 1 ? "warning" : "warnings"} · ${failCount} ${failCount === 1 ? "issue" : "issues"} across ${allStatuses.length} checks.`}
                  </p>
                </div>
              </div>
              <div className="dr-banner-right">
                <div className="dr-pills" aria-label="Diagnostic summary counts">
                  <span className="dr-pill ok"><StatusIcon status="ok" size={12} /><b>{passCount}</b> Pass</span>
                  <span className={`dr-pill warn${warnCount === 0 ? " dim" : ""}`}><StatusIcon status="warn" size={12} /><b>{warnCount}</b> {warnCount === 1 ? "Warning" : "Warnings"}</span>
                  <span className={`dr-pill fail${failCount === 0 ? " dim" : ""}`}><StatusIcon status="fail" size={12} /><b>{failCount}</b> {failCount === 1 ? "Issue" : "Issues"}</span>
                </div>
                <Button
                  variant={failCount > 0 ? "attn" : "fill"}
                  size="sm"
                  className="dr-recheck"
                  onClick={recheck}
                  disabled={checking}
                  aria-busy={checking || undefined}
                >
                  <svg className={checking ? "dr-spin" : undefined} width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.65" aria-hidden="true">
                    <path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.7M13.5 2.5v2.7h-2.7" strokeLinecap="round" strokeLinejoin="round" />
                  </svg>
                  {checking ? "Checking…" : "Re-check"}
                </Button>
              </div>
            </section>

            <div className="dr-cols">
              <div className="dr-col-side">
                {svcTotal > 0 && (
                  <section className="dr-sec" aria-label="Services">
                    <Head right={`${svcPass} of ${svcTotal} pass`} tone={svcTone}>Services &amp; infrastructure</Head>
                    {svcRows.map(({ key, status, s }) => {
                      const svcLabel = SERVICE[key] ?? key.replace(/_/g, " ");
                      return (
                        <Check
                          key={key}
                          status={status}
                          recheck={recheck}
                          checking={checking}
                          label={
                            <span className="bi-row">
                              <BrandIcon kind="service" id={key} name={svcLabel} size={20} />
                              {svcLabel}
                            </span>
                          }
                          detail={
                            <>
                              <span>{s.reachable ? (s.healthy === false ? "Reachable, but not healthy on " : "Answering on ") : "Not answering on "}</span>
                              <span className="code dr-addr">{s.addr}</span>
                              {s.http_status ? <span>{` · HTTP ${s.http_status}`}</span> : null}
                              {s.error ? <span>{` · ${s.error}`}</span> : null}
                            </>
                          }
                          fix={s.reachable ? null : key === "hub" ? "start the hub, then run the check again." : null}
                        />
                      );
                    })}
                    {patcherShown && (
                      <Check
                        status={patcherStatus}
                        recheck={recheck}
                        checking={checking}
                        label={
                          <>
                            <span className="bi-row">
                              <BrandIcon kind="service" id="agent-patcher" name="Agent Patcher" size={20} />
                              Agent Patcher
                            </span>
                            <span className="dr-id">agent-patcher</span>
                          </>
                        }
                        headline={
                          d.agent_patcher.error
                            ? "Patcher unavailable"
                            : driftedCount > 0
                              ? "Patch drift detected"
                              : undefined
                        }
                        detail={
                          d.agent_patcher.error ??
                          (driftedCount === 0
                            ? "Found · no drift"
                            : driftedNames.length > 0
                              ? `Drift detected in ${driftedCount} ${driftedCount === 1 ? "agent" : "agents"}: ${driftedNames.join(", ")}`
                              : `Drift detected in ${driftedCount} ${driftedCount === 1 ? "agent" : "agents"}`)
                        }
                        fix={patcherFix}
                      />
                    )}
                  </section>
                )}

                {d.probes && d.probes.length > 0 && (
                  <section className="dr-sec" aria-label="Probe sheets">
                    <Head right={`${d.probes.length} recorded`}>Probe sheets · handshake only</Head>
                    <div className="dr-sheets">
                      {d.probes.map((p) => {
                        const facts = (p.sheet.facts && typeof p.sheet.facts === "object" ? p.sheet.facts : p.sheet) as Record<string, unknown>;
                        const disp = agentDisplay(p.agent, agents.find((x) => x.name === p.agent)?.display);
                        return (
                          <details key={p.agent} className="dr-sh">
                            <summary>
                              <span className="bi-row"><BrandIcon kind="agent" id={p.agent} name={disp} size={18} />{disp}</span>
                              <span className="dr-id">{driverLabel(String(p.sheet.driver ?? ""))}</span>
                            </summary>
                            <dl className="dr-sheet">
                              {Object.entries(facts).map(([k, v]) => (<div key={k}><dt>{k}</dt><dd>{val(v)}</dd></div>))}
                            </dl>
                            {p.at && <div className="dr-sheetnote">Probed {p.at}</div>}
                          </details>
                        );
                      })}
                    </div>
                  </section>
                )}
              </div>

              <section className="dr-sec dr-sec-agents" aria-label="Agents">
                <Head
                  right={agentFails > 0 ? `${readyCount} ready · ${agentFails} blocked` : `All ${readyCount} ready`}
                  tone={agentsTone}
                >
                  Coding agents
                </Head>
                {agentRows.map(({ a, status }) => {
                  const rawDetail = a.patch?.detail?.replace(/\b(\w+)\s+\1\b/gi, "$1");
                  const note = a.patch?.state === "unpatched" || !a.patch?.state
                    ? "no patch"
                    : a.patch?.state
                      ? `${a.patch.state}${rawDetail && rawDetail.length <= 32 && !/\d/.test(rawDetail) ? ` · ${rawDetail}` : ""}`
                      : null;
                  // a sign-in the server cannot read fails nothing: the row passes and says so
                  const signIn = uncheckedWord(a.account)?.toLowerCase();
                  const detail = status === "ok"
                    ? [driverLabel(a.driver), note, signIn].filter(Boolean).join(" · ")
                    : status === "warn"
                      ? [driverLabel(a.driver), note, "drift detected", signIn].filter(Boolean).join(" · ")
                      : undefined;
                  const name = agentDisplay(a.name, a.display);
                  const meta = [name.toLowerCase() !== a.name.toLowerCase() ? a.name : null, a.version].filter(Boolean).join(" · ");
                  return (
                    <Check
                      key={a.name}
                      status={status}
                      verdict={status === "ok" ? "OK" : status === "warn" ? "Warn" : "Fail"}
                      recheck={recheck}
                      checking={checking}
                      label={
                        <>
                          <span className="bi-row"><BrandIcon kind="agent" id={a.name} name={name} size={20} />{name}</span>
                          {meta ? <span className="dr-id">{meta}</span> : null}
                        </>
                      }
                      headline={status === "fail" ? a.headline ?? "Needs attention" : status === "warn" ? "Patch drift detected" : undefined}
                      detail={detail}
                      fix={status === "ok" ? null : a.fix}
                    />
                  );
                })}
              </section>
            </div>
          </>
        )}
          </div>
        )}
      </div>
    </Page>
  );
}
