import { useEffect, useRef, useState, type ReactNode } from "react";
import { api } from "../api/client";
import type { DoctorAgent } from "../api/types";
import { BrandIcon } from "../components/BrandIcon";
import { PageHead, Page } from "../components/PageHead";
import { SectionsSkeleton } from "../components/Skeletons";
import { Button, ErrorLine } from "../components/ui";
import { agentDisplay, driverLabel } from "../format";
import { useDoctor } from "../api/queries";
import { useStore } from "../state/store";

function Check({ ok, label, detail, headline, fix, recheck, checking }: { ok: boolean; label: ReactNode; detail?: string; headline?: string; fix?: string | null; recheck?: () => void; checking?: boolean }) {
  return (
    <div className={`dr-rw${ok ? "" : " bad"}`}>
      <span className={`dr-verdict ${ok ? "pass" : "fail"}`}><span className="dr-led" aria-hidden="true" />{ok ? "Pass" : "Fail"}</span>
      <span className="dr-nm">{label}</span>
      <span className="dr-det">
        {headline && <span className="b">{headline}</span>}
        {detail}
        {fix && <span className="dr-fix">To fix: {fix.replace(/^([A-Z])([a-z])/, (_, a, b) => a.toLowerCase() + b)}</span>}
      </span>
      {!ok && recheck ? <Button size="sm" onClick={recheck} disabled={checking} aria-busy={checking || undefined}>{checking ? "Checking…" : "Run the check again"}</Button> : <span />}
    </div>
  );
}

const SERVICE: Record<string, string> = { hub: "Hub", meter_front_door: "Meter front door" };
const val = (v: unknown): string => (v == null ? "–" : typeof v === "string" ? v : typeof v === "object" ? JSON.stringify(v, null, 1) : String(v));

function Head({ children, right }: { children: string; right?: string }) {
  return <div className="lbl dr-head"><span>{children}</span>{right && <span className="r">{right}</span>}</div>;
}

export function DoctorScreen() {
  // "Run the check again" also asks each agent for the models it offers (read on the next load only).
  const again = useRef(false);
  // shared with Start and the fetch-ahead: a visit soon after either paints at once and asks nothing
  const { data: d, error, refreshing, answers, reload } = useDoctor(() => { const r = again.current; again.current = false; return api.doctor(r); });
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
  const recheck = () => { if (!checking) { setChecking(true); again.current = true; reload(); } };
  const isReady = (a: DoctorAgent) => a.ready ?? (a.binary_found && a.headless_resolved && a.start_allowed);
  const ready = d ? d.agents.filter(isReady).length : 0;
  const fails = d ? d.agents.length - ready : 0;
  const svc = d ? [
    ...Object.entries(d.services).map(([k, s]) => ({ key: k, ok: s.reachable && s.healthy !== false, s })),
  ] : [];
  const patcherOk = d ? !d.agent_patcher.error && d.agent_patcher.drift.length === 0 : true;
  const svcPass = svc.filter((x) => x.ok).length + (patcherOk ? 1 : 0);
  const svcTotal = svc.length + 1;
  return (
    <Page refreshing={refreshing}>
      <PageHead label="Checks" title="Is everything" accent="healthy" stats={d ? [{ v: String(d.summary.agents_total), l: "Agents" }, { v: String(ready), l: "Ready to start" }, { v: String(fails), l: "Needs attention", attn: fails > 0 }] : []} />
      <div className="dr-page">
        {error && <ErrorLine error={`The checks could not be run: ${error}`} />}
        {!d && !error && <SectionsSkeleton label="Running the checks" sections={2} rows={4} rowH={58} />}
        {d && (
          <>
            <section className="dr-sec" aria-label="Services">
              <Head right={`${svcPass} of ${svcTotal} pass`}>Services</Head>
              {svc.map(({ key, ok, s }) => (
                <Check key={key} ok={ok} recheck={recheck} checking={checking} label={SERVICE[key] ?? key.replace(/_/g, " ")}
                  detail={`${s.reachable ? (s.healthy === false ? "Reachable, but not healthy" : "Answering") : "Not answering"} on ${s.addr}${s.http_status ? ` · HTTP ${s.http_status}` : ""}${s.error ? ` · ${s.error}` : ""}`}
                  fix={s.reachable ? null : key === "hub" ? "start the hub, then run the check again." : null} />
              ))}
              <Check ok={patcherOk} recheck={recheck} checking={checking} label="agent-patcher" detail={d.agent_patcher.error ?? (d.agent_patcher.drift.length === 0 ? "Found, no drift" : `Drift in ${d.agent_patcher.drift.length} agents`)} />
            </section>
            <section className="dr-sec" aria-label="Agents">
              <Head right={`${ready} pass · ${fails} fail`}>Agents</Head>
              {d.agents.map((a) => {
                const ok = isReady(a);
                const note = a.patch?.state === "unpatched" || !a.patch?.state ? "no patch" : a.patch?.state ? `${a.patch.state}${a.patch.detail && a.patch.detail.length <= 32 && !/\d/.test(a.patch.detail) ? `, ${a.patch.detail}` : ""}` : null;
                const detail = ok ? [driverLabel(a.driver), a.version, note].filter(Boolean).join(" · ") : undefined;
                const name = agentDisplay(a.name, a.display);
                return (
                  <Check key={a.name} ok={ok} recheck={recheck} checking={checking}
                    label={<><span className="bi-row"><BrandIcon kind="agent" id={a.name} name={name} size={20} />{name}</span>{name.toLowerCase() !== a.name.toLowerCase() || a.version ? <span className="dr-id">{[name.toLowerCase() !== a.name.toLowerCase() ? a.name : null, a.version].filter(Boolean).join(" ")}</span> : null}</>}
                    headline={ok ? undefined : a.headline ?? "Needs attention"} detail={detail} fix={ok ? null : a.fix} />
                );
              })}
            </section>
            {d.probes && d.probes.length > 0 && (
              <section className="dr-sec" aria-label="Probe sheets">
                <Head right="One per agent">Probe sheets · handshake only, no prompt</Head>
                <div className="dr-sheets">
                  {d.probes.map((p) => {
                    const facts = (p.sheet.facts && typeof p.sheet.facts === "object" ? p.sheet.facts : p.sheet) as Record<string, unknown>;
                    return (
                      <details key={p.agent} className="dr-sh">
                        <summary><span className="bi-row"><BrandIcon kind="agent" id={p.agent} name={p.agent} size={18} />{agentDisplay(p.agent, agents.find((x) => x.name === p.agent)?.display)}</span> <span className="dr-id">{driverLabel(String(p.sheet.driver ?? ""))}</span></summary>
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
          </>
        )}
      </div>
    </Page>
  );
}
