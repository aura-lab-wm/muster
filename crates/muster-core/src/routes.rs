//! Routes per agent: the agent's own plan routes (from its manifest) plus the rocco gateway
//! catalogue. muster reads no credential: the catalogue comes from `rocco-agents catalog --json`,
//! which reads its own key. The denylist is applied to every route here.

use crate::manifest::Manifest;
use crate::{denylist, labels, paths, proc, sanitize};
use anyhow::{anyhow, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct CostPerToken {
    #[serde(rename = "in")]
    pub input: Option<f64>,
    pub out: Option<f64>,
    pub cache_read: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GatewayModel {
    pub id: String,
    pub group: String,
    #[serde(default)]
    pub label: String,
    pub ctx: u64,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub reasoning: bool,
    pub cost_per_token: CostPerToken,
    /// metered / local / unpriced / cloud
    pub billing: String,
    /// host:port only
    #[serde(default)]
    pub api_base: String,
    #[serde(default)]
    pub upstream: String,
}

#[derive(Debug, Clone, Deserialize)]
struct CatalogFile {
    models: Vec<GatewayModel>,
}

#[derive(Debug, Clone, Default)]
pub struct Gateway {
    pub models: Vec<GatewayModel>,
    pub source: Option<PathBuf>,
    pub error: Option<String>,
    /// Rows dropped for an id outside the route-id grammar.
    pub rejected_ids: usize,
    /// Gateway models the spend guard refuses (HTTP 402) until the operator confirms a price:
    /// read from `agent-patcher quota prices` (read-only; muster never sets a price).
    pub unpriced: std::collections::BTreeSet<String>,
    /// The rates the meter charges (`agent-patcher quota prices`, the prices behind every
    /// `spend.jsonl` row). They replace the catalogue's `cost_per_token`, which can be stale.
    pub meter_prices: std::collections::BTreeMap<String, MeterPrice>,
}

/// One confirmed rate of the meter, per 1M tokens.
#[derive(Debug, Clone, PartialEq)]
pub struct MeterPrice {
    pub in_per_m: f64,
    pub out_per_m: f64,
    /// Cache reads cost this times the input rate.
    pub cache_read_mult: Option<f64>,
    /// Where the meter says the rate comes from (`meter.mjs, confirmed`).
    pub source: String,
}

/// The confirmed rates in `agent-patcher quota prices`: `<id>  in $3  out $5 /1M  cache-read x0.1
/// (source)`. A line that does not have this shape is skipped.
pub fn parse_meter_prices(text: &str) -> std::collections::BTreeMap<String, MeterPrice> {
    let num = |s: &str, p: char| {
        s.strip_prefix(p)
            .and_then(|x| x.parse::<f64>().ok())
            .filter(|x| x.is_finite() && *x >= 0.0)
    };
    text.lines()
        .filter_map(|l| {
            let (head, source) = match l.find('(') {
                Some(i) => (&l[..i], l[i + 1..].trim().strip_suffix(')').unwrap_or("")),
                None => (l, ""),
            };
            let w: Vec<&str> = head.split_whitespace().collect();
            let id = *w.first()?;
            if !valid_id(id) || w.get(1) != Some(&"in") || w.get(3) != Some(&"out") {
                return None;
            }
            let (i, o) = (num(w.get(2)?, '$')?, num(w.get(4)?, '$')?);
            if w.get(5) != Some(&"/1M") {
                return None;
            }
            let cr = w
                .iter()
                .position(|x| *x == "cache-read")
                .and_then(|k| num(w.get(k + 1)?, 'x'));
            Some((
                id.to_string(),
                MeterPrice {
                    in_per_m: i,
                    out_per_m: o,
                    cache_read_mult: cr,
                    source: sanitize::clean_trunc(source, 120),
                },
            ))
        })
        .collect()
}

/// The meter's rate stands in for the catalogue's on every model it prices.
pub fn apply_meter_prices(
    models: &mut [GatewayModel],
    prices: &std::collections::BTreeMap<String, MeterPrice>,
) {
    for m in models {
        if let Some(p) = prices.get(&m.id) {
            m.cost_per_token = CostPerToken {
                input: Some(p.in_per_m / 1e6),
                out: Some(p.out_per_m / 1e6),
                cache_read: p.cache_read_mult.map(|x| p.in_per_m * x / 1e6),
            };
        }
    }
}

/// The model ids `agent-patcher quota prices` lists as `UNPRICED`: one line per model, the id first.
pub fn parse_unpriced(text: &str) -> std::collections::BTreeSet<String> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let id = w.next()?;
            let rest: Vec<&str> = w.collect();
            (rest.first() == Some(&"UNPRICED") && valid_id(id)).then(|| id.to_string())
        })
        .collect()
}

/// The prices the gateway's spend guard has not confirmed. Best effort: no tool, a failure or a
/// timeout means "nothing known", never an error for the route list.
pub fn load_unpriced() -> std::collections::BTreeSet<String> {
    parse_unpriced(&quota_prices_text())
}

/// `agent-patcher quota prices`, or nothing when the tool is missing or fails.
fn quota_prices_text() -> String {
    let Some(bin) = crate::patcher::locate() else {
        return String::new();
    };
    let argv = vec![
        bin.to_string_lossy().into_owned(),
        "quota".into(),
        "prices".into(),
    ];
    match proc::run(&argv, Duration::from_secs(10)) {
        Ok(o) if o.success() => o.stdout_text(),
        _ => String::new(),
    }
}

/// `$MUSTER_ROCCO_AGENTS`, the `[gateway] rocco_agents` of the user's overlay
/// (`<muster home>/agents.local.toml`, see [`crate::overlay`]), then `rocco-agents` on `$PATH`.
/// The gateway is optional: without it an agent has no gateway routes, and nothing else changes.
pub fn locate_rocco_agents() -> Option<PathBuf> {
    if let Some(p) = crate::env::var_os("MUSTER_ROCCO_AGENTS").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    crate::overlay::rocco_agents(&paths::muster_home()).or_else(|| paths::which("rocco-agents"))
}

pub fn parse_catalog(text: &str) -> Result<Vec<GatewayModel>> {
    let f: CatalogFile = serde_json::from_str(text).map_err(|e| anyhow!("catalog JSON: {e}"))?;
    Ok(f.models)
}

pub fn load_gateway() -> Gateway {
    load_gateway_with(load_catalog, quota_prices_text)
}

/// The catalogue and the meter's prices are two processes: they run side by side.
fn load_gateway_with(catalog: fn() -> Gateway, prices: fn() -> String) -> Gateway {
    let (mut g, prices) = std::thread::scope(|s| {
        let p = s.spawn(prices);
        let g = catalog();
        (g, p.join().unwrap_or_default())
    });
    g.unpriced = parse_unpriced(&prices);
    g.meter_prices = parse_meter_prices(&prices);
    apply_meter_prices(&mut g.models, &g.meter_prices);
    g
}

fn load_catalog() -> Gateway {
    let Some(bin) = locate_rocco_agents() else {
        return Gateway {
            error: Some("rocco-agents not found".into()),
            ..Default::default()
        };
    };
    let argv = vec![
        bin.to_string_lossy().into_owned(),
        "catalog".into(),
        "--json".into(),
    ];
    match proc::run(&argv, Duration::from_secs(45)) {
        Ok(o) if o.success() => match parse_catalog(&o.stdout_text()) {
            Ok(models) => {
                let total = models.len();
                let models: Vec<_> = models.into_iter().filter(|m| valid_id(&m.id)).collect();
                Gateway {
                    rejected_ids: total - models.len(),
                    models,
                    source: Some(bin),
                    error: None,
                    ..Default::default()
                }
            }
            Err(e) => Gateway {
                source: Some(bin),
                error: Some(sanitize::clean_trunc(&e.to_string(), 160)),
                ..Default::default()
            },
        },
        Ok(o) => {
            let why = if o.timed_out {
                "timed out".to_string()
            } else {
                format!("exit {:?}", o.code)
            };
            let tail = sanitize::clean_trunc(
                String::from_utf8_lossy(&o.stderr)
                    .lines()
                    .last()
                    .unwrap_or(""),
                160,
            );
            Gateway {
                source: Some(bin),
                error: Some(
                    format!("rocco-agents catalog --json failed ({why}) {tail}")
                        .trim()
                        .to_string(),
                ),
                ..Default::default()
            }
        }
        Err(e) => Gateway {
            source: Some(bin),
            error: Some(sanitize::clean_trunc(&e.to_string(), 160)),
            ..Default::default()
        },
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub agent: String,
    pub id: String,
    /// "plan" (the agent's own route: its manifest, a model it offers, or its default; started
    /// on its own login and config, `billing` says whether its plan pays) or "gateway"
    pub kind: &'static str,
    pub model: String,
    pub where_: String,
    pub label: String,
    /// Second line of a route row: "Anthropic · your plan".
    pub where_note: String,
    pub billing: String,
    pub group: Option<String>,
    pub ctx: Option<u64>,
    pub vision: Option<bool>,
    pub reasoning: Option<bool>,
    pub cost_per_token: Option<(Option<f64>, Option<f64>, Option<f64>)>,
    pub api_base: Option<String>,
    pub upstream: Option<String>,
    pub source: String,
}

impl Route {
    /// What the route costs, as a class: the gateway catalogue's `cloud` (an Ollama cloud model,
    /// which bills per token but lists a cost of 0) is `unpriced`, never free. A zero cost in the
    /// catalogue alone never makes a route free; only an explicit `free` does.
    pub fn billing_class(&self) -> &str {
        match self.billing.as_str() {
            "cloud" => "unpriced",
            other => other,
        }
    }

    /// Why a route has no price, for a route the catalogue lists without a real rate.
    pub fn price_note(&self) -> Option<String> {
        (self.billing == "cloud").then(|| {
            format!(
                "{} bills per token; its rate isn't in the catalogue",
                self.where_
            )
        })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "kind": self.kind, "model": self.model, "where": self.where_,
            "label": self.label, "where_note": self.where_note, "billing": self.billing, "billing_class": self.billing_class(), "price_note": self.price_note(), "group": self.group, "ctx": self.ctx,
            "vision": self.vision, "reasoning": self.reasoning,
            "cost_per_token": self.cost_per_token.map(|(i, o, c)| json!({"in": i, "out": o, "cache_read": c})),
            "api_base": self.api_base, "upstream": self.upstream, "source": self.source,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct AgentRoutes {
    pub routes: Vec<Route>,
    /// Gateway rows the denylist removed. Counted, never named.
    pub banned_dropped: usize,
}

/// Build the routes for one agent. The denylist is applied to every id, alias, upstream name and
/// plan route; banned rows are counted and dropped.
pub fn routes_for(m: &Manifest, gw: &[GatewayModel]) -> AgentRoutes {
    let mut out = AgentRoutes::default();
    for p in &m.plan_routes {
        if denylist::is_banned(&p.id) || denylist::is_banned(&p.model) {
            out.banned_dropped += 1;
            continue;
        }
        let anthropic = m.name == "claude";
        let model = labels::plan_model(&sanitize::clean(&p.model));
        out.routes.push(Route {
            agent: m.name.clone(),
            id: sanitize::clean(&p.id),
            kind: "plan",
            where_: sanitize::clean(&p.where_),
            label: labels::compose(&m.display, &model, &p.where_, anthropic),
            where_note: labels::where_note("plan", &sanitize::clean(&p.where_), &p.billing),
            model,
            billing: sanitize::clean(&p.billing),
            group: None,
            ctx: None,
            vision: None,
            reasoning: None,
            cost_per_token: None,
            api_base: None,
            upstream: None,
            source: sanitize::clean(&p.source),
        });
    }
    if m.gateway {
        for g in gw {
            if m.gateway_skip_groups.iter().any(|s| s == &g.group) {
                continue;
            }
            if [&g.id, &g.label, &g.upstream, &g.api_base]
                .iter()
                .any(|s| denylist::is_banned(s))
            {
                out.banned_dropped += 1;
                continue;
            }
            out.routes.push(Route {
                agent: m.name.clone(),
                id: sanitize::clean(&g.id),
                kind: "gateway",
                model: labels::model_name(&sanitize::clean(&g.id)),
                where_: labels::where_of_group(&g.group).to_string(),
                label: labels::gateway_label(&m.display, &g.id, &g.group),
                where_note: labels::where_note(
                    "gateway",
                    labels::where_of_group(&g.group),
                    &g.billing,
                ),
                billing: sanitize::clean(&g.billing),
                group: Some(sanitize::clean(&g.group)),
                ctx: Some(g.ctx),
                vision: Some(g.vision),
                reasoning: Some(g.reasoning),
                cost_per_token: Some((
                    g.cost_per_token.input,
                    g.cost_per_token.out,
                    g.cost_per_token.cache_read,
                )),
                api_base: Some(sanitize::clean(&g.api_base)),
                upstream: Some(sanitize::clean(&g.upstream)),
                source: "rocco-agents catalog --json".into(),
            });
        }
    }
    order_plan_routes(&mut out.routes);
    out
}

/// The route id of "the model the agent picks itself", for an ACP agent whose catalogue is not
/// known yet.
pub const DEFAULT_ROUTE: &str = "default";

/// Does this agent's route list grow from the models it reports itself? An ACP agent's come from
/// `session/new`, Codex's from its app-server's `model/list`; both are read with no prompt and
/// kept on the agent's probe sheet (`models_offered`), so the list follows the agent's own
/// catalogue instead of a list written into its manifest. DSH never does: it is pinned to the
/// gateway and starts only on a route the user picked. Claude Code has no model-list call.
pub fn lists_offered_models(m: &Manifest) -> bool {
    use crate::manifest::Driver;
    match m.driver {
        Driver::Acp => !m.route_required,
        Driver::CodexAppServer => true,
        Driver::ClaudeStream => false,
    }
}

/// Is a model an agent advertises really a gateway route? An agent that is wired to the rocco
/// gateway lists the gateway's models too: those are gateway routes (billed there), never plan
/// routes. The route listing and the launch planner both decide with this one function.
pub fn offered_is_gateway(m: &Manifest, gw: &[GatewayModel], id: &str) -> bool {
    let bare = id.strip_prefix("rocco/").unwrap_or(id);
    m.gateway && (id.starts_with("rocco/") || gw.iter().any(|g| g.id == bare))
}

/// [`routes_for`] plus what the agent itself offers: the manifest's plan routes, then one plan
/// route per offered model (deduped by id, the denylist applied again), then the gateway rows. An
/// ACP agent with no known catalogue (`offered` is `None` or empty) still gets one
/// "Default model" route, so it can always start.
pub fn routes_with_catalogue(
    m: &Manifest,
    gw: &[GatewayModel],
    offered: Option<&[crate::catalogue::Offered]>,
) -> AgentRoutes {
    let mut out = routes_for(m, gw);
    if !lists_offered_models(m) {
        return out;
    }
    let where_ = sanitize::clean(m.plan_where.as_deref().unwrap_or("your plan"));
    let mut extra: Vec<Route> = Vec::new();
    let mut seen: Vec<String> = out.routes.iter().map(|r| r.id.clone()).collect();
    for o in offered.unwrap_or(&[]) {
        if denylist::is_banned(&o.id) || denylist::is_banned(&o.name) {
            out.banned_dropped += 1;
            continue;
        }
        if !valid_id(&o.id) {
            continue;
        }
        if let Some(h) = &o.endpoint {
            // a route the manifest lists that the agent's own config sends to another endpoint
            // runs there: placed and billed as that endpoint, as the launch bills it
            if let Some(r) = out
                .routes
                .iter_mut()
                .find(|r| r.kind == "plan" && r.id == o.id)
            {
                let at = labels::where_of_endpoint(h);
                r.billing = offered_billing(std::slice::from_ref(o), &o.id).into();
                r.label = labels::compose(&m.display, &r.model, &at, false);
                r.where_note = labels::where_note("plan", &at, &r.billing);
                r.where_ = at;
                r.source = format!("{}; {}", r.source, endpoint_source(h));
                continue;
            }
        }
        if seen.contains(&o.id) {
            continue;
        }
        // An agent that is wired to the rocco gateway lists the gateway's models too; those are
        // gateway routes (billed there), never plan routes.
        if offered_is_gateway(m, gw, &o.id) {
            continue;
        }
        seen.push(o.id.clone());
        let model = sanitize::clean(&o.id);
        // the agent's plan covers only what runs on its own service: a model it sends to
        // another endpoint runs there, billed in a way the agent does not say
        let billing = offered_billing(std::slice::from_ref(o), &o.id);
        let (at, source) = match &o.endpoint {
            Some(h) => (
                labels::where_of_endpoint(h),
                format!(
                    "{} session/new models (probe sheet); {}",
                    m.name,
                    endpoint_source(h)
                ),
            ),
            None => (
                where_.clone(),
                format!("{} session/new models (probe sheet)", m.name),
            ),
        };
        extra.push(Route {
            agent: m.name.clone(),
            id: model.clone(),
            kind: "plan",
            label: labels::compose(&m.display, &model, &at, false),
            where_note: labels::where_note("plan", &at, billing),
            where_: at,
            model,
            billing: billing.into(),
            group: None,
            ctx: None,
            vision: None,
            reasoning: None,
            cost_per_token: None,
            api_base: None,
            upstream: None,
            source,
        });
    }
    if extra.is_empty() && offered.is_none_or(|o| o.is_empty()) {
        let model = format!("Default model (what {} picks)", m.display);
        extra.push(Route {
            agent: m.name.clone(),
            id: DEFAULT_ROUTE.into(),
            kind: "plan",
            where_: where_.clone(),
            label: labels::compose(&m.display, &model, &where_, false),
            where_note: labels::where_note("plan", &where_, "plan"),
            model,
            billing: "plan".into(),
            group: None,
            ctx: None,
            vision: None,
            reasoning: None,
            cost_per_token: None,
            api_base: None,
            upstream: None,
            source: "the agent's own default; its model list is not known yet".into(),
        });
    }
    let at = out
        .routes
        .iter()
        .position(|r| r.kind != "plan")
        .unwrap_or(out.routes.len());
    out.routes.splice(at..at, extra);
    out
}

/// Where a route's source says the agent sends it.
fn endpoint_source(host: &str) -> String {
    format!("the agent sends it to {}", sanitize::clean_trunc(host, 100))
}

/// The endpoint the agent says it sends a model to, when the catalogue names one.
pub fn offered_endpoint<'a>(offered: &'a [crate::catalogue::Offered], id: &str) -> Option<&'a str> {
    offered
        .iter()
        .find(|o| o.id == id)
        .and_then(|o| o.endpoint.as_deref())
}

/// How a model the agent offers is billed: `plan` when it runs on the agent's own service,
/// `unknown` when the agent sends it to another endpoint (its own config names one: muster knows
/// where it runs, not who pays). The route listing and the launch planner both use this.
pub fn offered_billing(offered: &[crate::catalogue::Offered], id: &str) -> &'static str {
    match offered_endpoint(offered, id) {
        Some(_) => "unknown",
        None => "plan",
    }
}

/// [`routes_with_catalogue`] with the catalogue saved under `home` by the last probe.
pub fn routes_live(m: &Manifest, gw: &[GatewayModel], home: &std::path::Path) -> AgentRoutes {
    let cat = crate::catalogue::load(home, &m.name);
    routes_with_catalogue(m, gw, cat.as_deref())
}

/// A built-in alias (`Sonnet · newest alias`) follows the explicit routes of its family.
fn order_plan_routes(routes: &mut [Route]) {
    let family = |r: &Route| {
        r.model
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_lowercase()
    };
    let mut firsts: Vec<String> = Vec::new();
    for r in routes.iter().filter(|r| r.kind == "plan") {
        let f = family(r);
        if !firsts.contains(&f) {
            firsts.push(f);
        }
    }
    let plan_end = routes.iter().take_while(|r| r.kind == "plan").count();
    routes[..plan_end].sort_by_key(|r| {
        (
            firsts.iter().position(|f| *f == family(r)),
            r.model.contains("newest alias"),
        )
    });
}

/// One reading of the plan windows `/money` reports (the same pool, built in `plan_windows`: live
/// `rate_limit` events, `dsh-hub status` and Codex's rollout files).
#[derive(Debug, Clone, PartialEq)]
pub struct PlanWindow {
    /// `5-hour`, `weekly`, or a model-scoped one such as `weekly Fable`.
    pub window: String,
    pub used_pct: f64,
    pub resets_at: Option<u64>,
    /// The reading is old (see `plan_windows::STALE_S`) or its window has since reset.
    pub stale: bool,
    /// The window's reset time has passed: the figure belongs to a window that no longer exists.
    /// Such a reading is shown (labelled stale) but never enforced as a current limit.
    pub reset_passed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanUse {
    /// `5h 5% · week 6%`
    pub text: String,
    /// A window at 100% that applies to this route: its name and reset time.
    pub limited: Option<(String, Option<u64>)>,
}

/// Plan use for one plan route. A model-scoped window applies only to a route whose model names
/// the scope; a window that cannot say its scope is ignored. `None` when no window applies.
pub fn plan_use(model: &str, windows: &[PlanWindow]) -> Option<PlanUse> {
    let model = model.to_lowercase();
    let mut five = None;
    let mut week = None;
    let mut scoped: Vec<(String, &PlanWindow)> = Vec::new();
    for w in windows {
        if ascii_prefix_rest(&w.window, "5-hour").is_some_and(|r| r.trim().is_empty()) {
            five = Some(w);
        } else if let Some(rest) = ascii_prefix_rest(&w.window, "weekly") {
            // the prefix is cut from the ORIGINAL text: lowercasing can change byte lengths
            // (the Kelvin sign shrinks, a dotted capital I grows), so offsets never cross strings
            let rest = rest.trim();
            let lower = rest.to_lowercase();
            if rest.is_empty() {
                week = Some(w);
            } else if lower != "scoped" && model.contains(&lower) {
                scoped.push((rest.to_string(), w));
            }
        }
    }
    let pct = |w: &PlanWindow| {
        if w.stale || w.reset_passed {
            format!("{:.0}% (stale)", w.used_pct)
        } else {
            format!("{:.0}%", w.used_pct)
        }
    };
    let mut parts = Vec::new();
    let mut limited = None;
    let mut note = |label: String, w: &PlanWindow, name: &str| {
        parts.push(format!("{label} {}", pct(w)));
        // a reading whose reset has passed is history, not a current limit
        if w.used_pct >= 100.0 && !w.reset_passed && limited.is_none() {
            limited = Some((name.to_string(), w.resets_at));
        }
    };
    if let Some(w) = five {
        note("5h".into(), w, "5-hour");
    }
    if let Some(w) = week {
        note("week".into(), w, "weekly");
    }
    for (name, w) in &scoped {
        note(format!("{name} week"), w, &format!("weekly {name}"));
    }
    if parts.is_empty() {
        return None;
    }
    Some(PlanUse {
        text: parts.join(" \u{b7} "),
        limited,
    })
}

/// What follows `prefix` (ASCII, compared case-insensitively) at the start of `s`; `None` when `s`
/// does not start with it or the cut would fall inside a multi-byte character.
pub fn ascii_prefix_rest<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

/// A route id is `[A-Za-z0-9._:/[]-]{1,120}`; anything else never reaches a picker or an argv.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 120
        && id
            .chars()
            // `(`/`)`: Qwen Code names its models `<id>(<provider>)`; ids only reach argv
            // elements (no shell), JSON values and URL-encoded query values
            .all(|c| c.is_ascii_alphanumeric() || "._:/[]()-".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_and_the_prices_are_read_side_by_side() {
        let t = std::time::Instant::now();
        let g = load_gateway_with(
            || {
                std::thread::sleep(Duration::from_millis(300));
                Gateway {
                    error: Some("x".into()),
                    ..Default::default()
                }
            },
            || {
                std::thread::sleep(Duration::from_millis(300));
                String::new()
            },
        );
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(g.error.as_deref(), Some("x"));
    }
    use crate::registry::Registry;

    fn gm(id: &str, group: &str, upstream: &str) -> GatewayModel {
        GatewayModel {
            id: id.into(),
            group: group.into(),
            label: format!("{group} · {id}"),
            ctx: 131072,
            vision: false,
            reasoning: false,
            cost_per_token: CostPerToken {
                input: None,
                out: None,
                cache_read: None,
            },
            billing: "unpriced".into(),
            api_base: "10.0.0.5:8001".into(),
            upstream: upstream.into(),
        }
    }

    #[test]
    fn denylist_hits_ids_aliases_and_upstream_names() {
        let b = denylist::BANNED_FAMILY;
        let reg = Registry::builtin().unwrap();
        let gw = vec![
            gm("claude-rocco-qwen3.8-27b", "rocco", "openai/qwen"),
            gm(&format!("claude-nearai-{b}-v4"), "NEAR", "custom/x"),
            gm("innocent-alias", "Mac", &format!("custom_openai/{b}-ai/V4")),
            gm("glm-5.2:cloud", "Ollama cloud", "ollama/glm"),
        ];
        let r = routes_for(
            reg.get("qwen")
                .unwrap_or_else(|| reg.get("claude").unwrap()),
            &gw,
        );
        assert_eq!(r.banned_dropped, 2);
        let text = serde_json::to_string(&r.routes.iter().map(Route::to_json).collect::<Vec<_>>())
            .unwrap();
        assert!(!denylist::is_banned(&text));
        assert!(text.contains("qwen3.8-27b") && text.contains("glm-5.2:cloud"));
    }

    #[test]
    fn the_meters_confirmed_rate_replaces_a_stale_catalogue_price() {
        // `agent-patcher quota prices` on 2026-11-15 (the denylisted family's line swapped for a
        // neutral id); the catalogue then listed glm53-large at $5/$5 and base at $3/$3, while the
        // meter charges, and docs.abliteration.ai/pricing lists, $3/$5 and $1/$3
        let text = "claude-abliteration-glm53-large          in $3  out $5 /1M  cache-read x0.1  (meter.mjs, confirmed)\n\
claude-abliteration-base                 in $1  out $3 /1M  cache-read x0.1  (meter.mjs, confirmed)\n\
kimi-k2.6:cloud                          UNPRICED — llm-quota price kimi-k2.6:cloud <in $/1M> <out $/1M>\n\
claude-nearai-other-model                in $0.3  out $1.2 /1M  cache-read x0.02  (NEAR AI /v1/models pricing 2026-11-08 (input_cache_read $0.006/1M))\n\
claude-nearai-qwen3.8-27b-abliterated    in $0.04  out $1.35 /1M  cache-read x0.45  (NEAR AI /v1/models pricing 2026-11-08 (input_cache_read $0.018/1M))\n\
bad id with spaces in $1 out $2 /1M\n\
claude-x in $-1 out $2 /1M\n";
        let p = parse_meter_prices(text);
        assert_eq!(p.len(), 4, "{p:?}");
        let large = &p["claude-abliteration-glm53-large"];
        assert_eq!(
            (large.in_per_m, large.out_per_m, large.cache_read_mult),
            (3.0, 5.0, Some(0.1))
        );
        assert_eq!(large.source, "meter.mjs, confirmed");
        assert_eq!(
            p["claude-nearai-other-model"].source,
            "NEAR AI /v1/models pricing 2026-11-08 (input_cache_read $0.006/1M)"
        );
        assert!(!p.contains_key("kimi-k2.6:cloud"));
        // the unpriced list still reads from the same text
        assert!(parse_unpriced(text).contains("kimi-k2.6:cloud"));

        let mut stale = gm(
            "claude-abliteration-glm53-large",
            "abliteration",
            "anthropic/x",
        );
        stale.billing = "metered".into();
        stale.cost_per_token = CostPerToken {
            input: Some(5e-6),
            out: Some(5e-6),
            cache_read: None,
        };
        let mut unknown = gm("claude-nearai-not-in-meter", "NEAR", "custom/y");
        unknown.cost_per_token.input = Some(7e-6);
        let mut models = vec![stale, unknown];
        apply_meter_prices(&mut models, &p);
        let c = &models[0].cost_per_token;
        assert_eq!((c.input, c.out), (Some(3e-6), Some(5e-6)));
        assert!((c.cache_read.unwrap() - 3e-7).abs() < 1e-15);
        // a model the meter does not price keeps the catalogue's rate
        assert_eq!(models[1].cost_per_token.input, Some(7e-6));
    }

    #[test]
    fn an_ollama_cloud_route_with_a_zero_cost_is_unpriced_never_free() {
        let reg = Registry::builtin().unwrap();
        let mut cloud = gm("glm-5.2:cloud", "Ollama cloud", "ollama/glm");
        cloud.billing = "cloud".into();
        cloud.cost_per_token.input = Some(0.0);
        cloud.cost_per_token.out = Some(0.0);
        let mut free = gm("kimi-free", "Ollama cloud", "ollama/kimi");
        free.billing = "free".into();
        let r = routes_for(reg.get("claude").unwrap(), &[cloud, free]);
        let get = |m: &str| r.routes.iter().find(|x| x.model.contains(m)).unwrap();
        let c = get("GLM");
        assert_eq!(c.billing_class(), "unpriced");
        assert_eq!(
            c.price_note().unwrap(),
            "Ollama cloud bills per token; its rate isn't in the catalogue"
        );
        assert_eq!(c.to_json()["billing_class"], "unpriced");
        // a real `free` from the catalogue stays free
        let f = r.routes.iter().find(|x| x.billing == "free").unwrap();
        assert_eq!((f.billing_class(), f.price_note()), ("free", None));
    }

    #[test]
    fn claude_gets_plan_routes_and_the_gateway_but_agy_gets_neither_gateway() {
        let reg = Registry::builtin().unwrap();
        let gw = vec![gm("claude-rocco-qwen3.8-27b", "rocco", "openai/qwen")];
        let c = routes_for(reg.get("claude").unwrap(), &gw);
        assert!(c.routes.iter().filter(|r| r.kind == "plan").count() >= 5);
        assert!(c.routes.iter().any(|r| r.kind == "gateway"));
        let a = routes_for(reg.get("agy").unwrap(), &gw);
        assert!(a.routes.iter().all(|r| r.kind != "gateway"));
    }

    #[test]
    fn dsh_skips_the_rocco_group_it_already_reaches() {
        let reg = Registry::builtin().unwrap();
        let gw = vec![
            gm("claude-rocco-a", "rocco", "o/a"),
            gm("claude-mac-b", "Mac", "o/b"),
        ];
        let d = routes_for(reg.get("dsh").unwrap(), &gw);
        assert!(d.routes.iter().all(|r| r.group.as_deref() != Some("rocco")));
        assert!(d.routes.iter().any(|r| r.group.as_deref() == Some("Mac")));
    }

    #[test]
    fn dsh_route_list_never_holds_a_banned_entry_whatever_its_profile_default_is() {
        let reg = Registry::builtin().unwrap();
        let banned = format!("claude-{}-flash", crate::denylist::BANNED_FAMILY);
        let gw = vec![
            gm(&banned, "Mac", "o/x"),
            gm("claude-mac-b", "Mac", "o/b"),
            gm("claude-mac-c", "Mac", &format!("custom/{banned}")),
        ];
        let d = routes_for(reg.get("dsh").unwrap(), &gw);
        assert!(d.banned_dropped >= 1);
        assert!(d.routes.iter().any(|r| r.id == "claude-mac-b"));
        for r in &d.routes {
            assert!(
                !crate::denylist::is_banned(&r.to_json().to_string()),
                "{}",
                r.id
            );
        }
        assert!(reg.get("dsh").unwrap().route_required);
    }

    #[test]
    fn gateway_labels_never_call_a_routed_model_claude() {
        let reg = Registry::builtin().unwrap();
        let gw = vec![gm("claude-rocco-qwen3.8-27b", "rocco", "openai/qwen")];
        let r = routes_for(reg.get("claude").unwrap(), &gw);
        let g = r.routes.iter().find(|r| r.kind == "gateway").unwrap();
        assert_eq!(g.label, "Claude Code · Qwen3.8 27B · rocco");
        let r = routes_for(reg.get("grok").unwrap(), &gw);
        assert_eq!(
            r.routes.iter().find(|r| r.kind == "gateway").unwrap().label,
            "Grok · Qwen3.8 27B · rocco"
        );
    }

    fn win(w: &str, p: f64) -> PlanWindow {
        PlanWindow {
            window: w.into(),
            used_pct: p,
            resets_at: Some(1_795_000_000),
            stale: false,
            reset_passed: false,
        }
    }

    #[test]
    fn plan_use_fills_from_the_windows_and_scopes_by_model() {
        let ws = [
            win("5-hour", 5.0),
            win("weekly", 6.0),
            win("weekly Fable", 100.0),
        ];
        let u = plan_use("Opus 5.5 \u{b7} 1M", &ws).unwrap();
        assert_eq!(u.text, "5h 5% \u{b7} week 6%");
        assert!(u.limited.is_none());
        let f = plan_use("Fable 5.2", &ws).unwrap();
        assert_eq!(f.text, "5h 5% \u{b7} week 6% \u{b7} Fable week 100%");
        assert_eq!(
            f.limited,
            Some(("weekly Fable".into(), Some(1_795_000_000)))
        );
        assert_eq!(plan_use("Opus", &[win("weekly scoped", 100.0)]), None);
        assert_eq!(
            plan_use("Opus", &[win("weekly", 100.0), win("weekly scoped", 100.0)])
                .unwrap()
                .text,
            "week 100%"
        );
        assert_eq!(plan_use("Opus", &[]), None);
        let full = plan_use("Opus", &[win("weekly", 100.0)]).unwrap();
        assert_eq!(full.limited.unwrap().0, "weekly");
    }

    #[test]
    fn a_scoped_or_oddly_sized_window_never_passes_for_the_5_hour_one() {
        // a 5-hour window of one model, and a window that merely starts with a 5
        let ws = [
            win("5-hour scoped", 90.0),
            win("5-hour Spark", 91.0),
            win("window 45 min", 92.0),
            win("5-hour", 4.0),
        ];
        assert_eq!(plan_use("GPT", &ws).unwrap().text, "5h 4%");
        assert_eq!(plan_use("GPT", &ws[..3]), None);
    }

    #[test]
    fn plan_use_survives_case_folding_that_changes_byte_lengths() {
        // Kelvin sign (3 bytes) lowercases to `k` (1 byte): a contraction
        let ws = [win("weekly \u{212A}imi", 40.0)];
        assert_eq!(
            plan_use("Kimi K2", &ws).unwrap().text,
            "\u{212A}imi week 40%"
        );
        assert_eq!(plan_use("Opus", &ws), None);
        // a dotted capital I (2 bytes) lowercases to two chars, 3 bytes: an expansion
        let ws = [win("weekly \u{130}x", 10.0)];
        assert_eq!(plan_use("Opus", &ws), None);
        assert!(plan_use("i\u{307}x model", &ws).is_some());
        // a multi-byte character straddling the prefix length is not a panic
        for bad in [
            "wee\u{212A}ly",
            "weekl\u{130}",
            "\u{212A}\u{212A}\u{212A}",
            "w\u{130}",
        ] {
            let _ = plan_use("Opus", &[win(bad, 1.0)]);
        }
    }

    #[test]
    fn plan_models_are_normalised_and_aliases_follow_their_family() {
        let reg = Registry::builtin().unwrap();
        let r = routes_for(reg.get("claude").unwrap(), &[]);
        let names: Vec<_> = r.routes.iter().map(|x| x.model.as_str()).collect();
        assert_eq!(
            names,
            [
                "Opus 5.5 \u{b7} 1M",
                "Opus 4.8",
                "Sonnet 5",
                "Sonnet \u{b7} newest alias",
                "Haiku 5.5",
                "Haiku \u{b7} newest alias"
            ]
        );
        assert_eq!(r.routes[0].where_note, "Anthropic \u{b7} your plan");
        assert!(r.routes[0].label.contains("Opus 5.5 \u{b7} 1M"));
    }

    #[test]
    fn parses_the_catalog_shape_rocco_agents_emits() {
        let text = r#"{"count":1,"models":[{"id":"claude-nearai-q","group":"NEAR","label":"NEAR · q","ctx":262144,"vision":true,"reasoning":true,
          "cost_per_token":{"in":4e-08,"out":1.35e-06,"cache_read":null},"billing":"metered","api_base":"cloud-api.near.ai","upstream":"custom_openai/Qwen/Q"}]}"#;
        let m = parse_catalog(text).unwrap();
        assert_eq!(m[0].billing, "metered");
        assert_eq!(m[0].cost_per_token.out, Some(1.35e-06));
        assert!(parse_catalog("{}").is_err());
        assert!(valid_id(&m[0].id));
        for bad in ["x; rm -rf", "a\u{1b}b", "", &"a".repeat(121)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
        // Qwen Code names its models `<id>(<provider>)`
        assert!(valid_id("qwen3-coder-plus(openai)"));
        for bad in ["a(b) c", "a$(b)", "a`b`", "a|b"] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }

    fn off(ids: &[&str]) -> Vec<crate::catalogue::Offered> {
        ids.iter()
            .map(|i| crate::catalogue::Offered {
                id: (*i).into(),
                name: (*i).into(),
                current: false,
                endpoint: None,
            })
            .collect()
    }

    #[test]
    fn an_acp_agent_lists_its_offered_models_as_plan_routes_after_the_manifest_ones() {
        let reg = Registry::builtin().unwrap();
        let grok = reg.get("grok").unwrap();
        let o = off(&["grok-4.7", "grok-5-mini", "grok-5-mini", "has space"]);
        let r = routes_with_catalogue(grok, &[], Some(&o));
        let ids: Vec<_> = r.routes.iter().map(|x| x.id.as_str()).collect();
        // the manifest's grok-4.7 is kept once; the offered duplicate and the bad id are not listed
        assert_eq!(ids, ["grok-4.7", "grok-5-mini"]);
        let x = &r.routes[1];
        assert_eq!(
            (x.kind, x.billing.as_str(), x.where_.as_str()),
            ("plan", "plan", "xAI plan")
        );
        assert_eq!(x.where_note, "xAI \u{b7} your plan");
        assert_eq!(x.label, "Grok \u{b7} grok-5-mini \u{b7} xAI plan");
        // offered models come before any gateway route
        let gw = [GatewayModel {
            id: "claude-nearai-q".into(),
            group: "NEAR".into(),
            label: "q".into(),
            ctx: 1,
            vision: false,
            reasoning: false,
            cost_per_token: CostPerToken {
                input: None,
                out: None,
                cache_read: None,
            },
            billing: "metered".into(),
            api_base: "x".into(),
            upstream: "y".into(),
        }];
        let r = routes_with_catalogue(grok, &gw, Some(&o));
        assert_eq!(r.routes.last().unwrap().kind, "gateway");
        assert_eq!(r.routes[1].id, "grok-5-mini");
    }

    #[test]
    fn gateway_models_an_agent_lists_are_not_plan_routes() {
        let reg = Registry::builtin().unwrap();
        let o = off(&["grok-5-mini", "rocco/claude-nearai-q", "claude-nearai-q"]);
        let gw = [GatewayModel {
            id: "claude-nearai-q".into(),
            group: "NEAR".into(),
            label: "q".into(),
            ctx: 1,
            vision: false,
            reasoning: false,
            cost_per_token: CostPerToken {
                input: None,
                out: None,
                cache_read: None,
            },
            billing: "metered".into(),
            api_base: "x".into(),
            upstream: "y".into(),
        }];
        let r = routes_with_catalogue(reg.get("grok").unwrap(), &gw, Some(&o));
        let plan: Vec<_> = r
            .routes
            .iter()
            .filter(|x| x.kind == "plan")
            .map(|x| x.id.as_str())
            .collect();
        assert_eq!(plan, ["grok-4.7", "grok-5-mini"]);
        let r = routes_with_catalogue(reg.get("grok").unwrap(), &[], Some(&o));
        assert!(r.routes.iter().all(|x| !x.id.starts_with("rocco/")));
    }

    #[test]
    fn an_all_filtered_list_gets_no_default_route_but_an_unknown_one_does() {
        let reg = crate::registry::Registry::builtin().unwrap();
        let m = reg.get("agy").unwrap();
        let b = denylist::BANNED_FAMILY;
        let all = crate::catalogue::parse_session_new(
            &serde_json::json!({"models": {"availableModels": [{"modelId": format!("{b}-x")}]}}),
        );
        let r = routes_with_catalogue(m, &[], Some(&all));
        assert!(
            r.routes.iter().all(|x| x.id != DEFAULT_ROUTE),
            "default stands in for nothing"
        );
        let r = routes_with_catalogue(m, &[], None);
        assert!(r.routes.iter().any(|x| x.id == DEFAULT_ROUTE));
    }

    #[test]
    fn a_banned_offered_model_never_becomes_a_route() {
        let reg = Registry::builtin().unwrap();
        let b = denylist::BANNED_FAMILY;
        let o = vec![
            crate::catalogue::Offered {
                id: format!("x-{b}"),
                name: "n".into(),
                current: false,
                endpoint: None,
            },
            crate::catalogue::Offered {
                id: "fine".into(),
                name: format!("{b} fine"),
                current: false,
                endpoint: None,
            },
            crate::catalogue::Offered {
                id: "ok-1".into(),
                name: "ok".into(),
                current: false,
                endpoint: None,
            },
        ];
        let r = routes_with_catalogue(reg.get("agy").unwrap(), &[], Some(&o));
        assert_eq!(
            r.routes.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["ok-1"]
        );
        assert_eq!(r.banned_dropped, 2);
    }

    #[test]
    fn an_acp_agent_with_no_catalogue_still_gets_one_default_route() {
        let reg = Registry::builtin().unwrap();
        for known in [None, Some(&[][..])] {
            let r = routes_with_catalogue(reg.get("agy").unwrap(), &[], known);
            assert_eq!(r.routes.len(), 1);
            assert_eq!(r.routes[0].id, DEFAULT_ROUTE);
            assert_eq!(r.routes[0].model, "Default model (what Antigravity picks)");
            assert_eq!(r.routes[0].where_, "Google plan");
        }
        // the other agents' kinds are untouched: Claude and DSH get no default or offered route
        for n in ["claude", "dsh"] {
            let m = reg.get(n).unwrap();
            let plain = routes_for(m, &[]);
            let with = routes_with_catalogue(m, &[], Some(&off(&["zzz"])));
            assert_eq!(plain.routes.len(), with.routes.len(), "{n}");
        }
    }

    /// Codex's routes are the models its app-server listed (`model/list`, kept on its probe sheet),
    /// not a list in its manifest: a new Codex default is listed the day Codex lists it. With no
    /// list known yet, the one route is Codex's own default.
    #[test]
    fn codex_lists_the_models_its_app_server_offers() {
        let reg = Registry::builtin().unwrap();
        let codex = reg.get("codex").unwrap();
        assert!(
            codex.plan_routes.is_empty(),
            "no model list is written into the manifest"
        );
        for known in [None, Some(&[][..])] {
            let r = routes_with_catalogue(codex, &[], known);
            assert_eq!(r.routes.len(), 1);
            assert_eq!(r.routes[0].id, DEFAULT_ROUTE);
            assert_eq!(r.routes[0].model, "Default model (what Codex picks)");
            assert_eq!(r.routes[0].where_, "OpenAI plan");
        }
        let listed = crate::catalogue::parse_model_list(&json!({"data": [
            {"id": "gpt-6.2-sol", "displayName": "GPT-6.2-Sol", "isDefault": false},
            {"id": "gpt-6.2-astra", "displayName": "GPT-6.2-Astra", "isDefault": true},
            {"id": "gpt-6-astra", "displayName": "GPT-6-Astra", "isDefault": false}]}));
        let gw = [gm("claude-nearai-q", "NEAR", "custom/q")];
        let r = routes_with_catalogue(codex, &gw, Some(&listed));
        let rows: Vec<_> = r
            .routes
            .iter()
            .map(|x| (x.id.as_str(), x.kind, x.billing.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("gpt-6.2-astra", "plan", "plan"),
                ("gpt-6.2-sol", "plan", "plan"),
                ("gpt-6-astra", "plan", "plan"),
                ("claude-nearai-q", "gateway", "unpriced"),
            ]
        );
        assert_eq!(r.routes[0].where_, "OpenAI plan");
        assert_eq!(r.routes[0].label, "Codex · gpt-6.2-astra · OpenAI plan");
        // the saved sheet reads back to the same routes
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("probe")).unwrap();
        std::fs::write(
            d.path().join("probe/codex.json"),
            json!({"models_offered": crate::catalogue::to_json(&listed)}).to_string(),
        )
        .unwrap();
        let live = routes_live(codex, &[], d.path());
        assert_eq!(live.routes.len(), 3);
        assert_eq!(live.routes[0].id, "gpt-6.2-astra");
    }

    /// The sheet a refresh saved for Grok on 2026-11-16: its xAI models name no endpoint; the
    /// `qwen3.8-max` it lists is a `[model."qwen3.8-max"]` entry of its own config whose
    /// `base_url` is Alibaba's token-plan endpoint (the host below; other values fake).
    fn grok_sheet() -> Value {
        json!({"models_offered": [
            {"id": "grok-4.7", "name": "Grok 4.7", "current": true},
            {"id": "grok-4.6", "name": "Grok 4.6", "current": false},
            {"id": "qwen3.8-max", "name": "Qwen 3.8 Max", "current": false,
             "endpoint": "token-plan.ap-southeast-1.maas.aliyuncs.com"},
        ]})
    }

    #[test]
    fn a_model_the_agent_sends_to_another_endpoint_is_not_on_its_plan() {
        let reg = Registry::builtin().unwrap();
        let grok = reg.get("grok").unwrap();
        let cat = crate::catalogue::from_sheet(&grok_sheet()).unwrap();
        let r = routes_with_catalogue(grok, &[], Some(&cat));
        let get = |id: &str| r.routes.iter().find(|x| x.id == id).unwrap();
        // Grok's own model stays on the xAI plan
        let own = get("grok-4.6");
        assert_eq!(
            (own.where_.as_str(), own.billing.as_str()),
            ("xAI plan", "plan")
        );
        // the model Grok sends to Alibaba is neither on the xAI plan nor called plan-billed
        let q = get("qwen3.8-max");
        assert_eq!(q.where_, "Alibaba Cloud");
        assert_eq!(q.billing, "unknown");
        assert_eq!(q.billing_class(), "unknown");
        assert_eq!(q.label, "Grok \u{b7} qwen3.8-max \u{b7} Alibaba Cloud");
        assert_eq!(q.where_note, "Alibaba Cloud \u{b7} billing unknown");
        assert!(!q.to_json().to_string().contains("xAI"));
        // and no plan window is put on it
        assert_eq!(
            crate::plan_windows::route_plan_use(q, &[], 1_795_000_000, None),
            None
        );
        assert!(crate::plan_windows::route_plan_use(own, &[], 1_795_000_000, None).is_some());
        // the launch planner and the listing decide billing with the same rule
        assert_eq!(offered_billing(&cat, "qwen3.8-max"), "unknown");
        assert_eq!(offered_billing(&cat, "grok-4.6"), "plan");
    }

    #[test]
    fn routes_live_reads_the_saved_probe_sheet() {
        let reg = Registry::builtin().unwrap();
        let d = std::env::temp_dir().join(format!("muster-cat-{}", std::process::id()));
        std::fs::create_dir_all(d.join("probe")).unwrap();
        std::fs::write(
            d.join("probe/agy.json"),
            r#"{"models_offered":[{"id":"gemini-3.8-flash-low","name":"Flash low","current":false},{"id":"gemini-4-carbon-medium","name":"Carbon","current":true}]}"#,
        )
        .unwrap();
        let r = routes_live(reg.get("agy").unwrap(), &[], &d);
        let ids: Vec<_> = r.routes.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, ["gemini-3.8-flash-low", "gemini-4-carbon-medium"]);
        let none = routes_live(reg.get("agy").unwrap(), &[], &d.join("nowhere"));
        assert_eq!(none.routes[0].id, DEFAULT_ROUTE);
        let _ = std::fs::remove_dir_all(&d);
    }
}
