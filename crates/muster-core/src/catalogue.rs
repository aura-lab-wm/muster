//! The models an agent says it offers. An ACP agent's `session/new` returns them
//! (`models.availableModels` and `currentModelId`, or a config option with category `model`);
//! Codex's app-server answers `model/list` with them. muster reads them without ever sending a
//! prompt, keeps them in the agent's probe sheet (`models_offered`) and builds routes from them,
//! so a route list never goes stale with the agent's own catalogue. The denylist is applied on the
//! way in and again when routes are built.

use crate::{denylist, routes, sanitize};
use serde_json::{json, Value};
use std::path::Path;

/// One model an agent offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    /// The id the agent selects it by (the route id).
    pub id: String,
    pub name: String,
    /// The agent runs it by default.
    pub current: bool,
    /// The host the agent says it sends this model to: the `_meta.baseUrl` of its `session/new`
    /// entry, or the `base_url` the agent's own model config sets ([`config_endpoints`]). `None`
    /// when the agent names no endpoint: the model runs on the agent's own service.
    pub endpoint: Option<String>,
}

/// The endpoint of a model whose agent names one that is not a plain host.
pub const UNREADABLE_ENDPOINT: &str = "unknown";

/// The host (and port) of an endpoint URL, lowercased: `https://a.example/v1` -> `a.example`.
/// User info (`user:secret@`) is never kept. `None` for anything that is not a plain host.
pub fn endpoint_host(url: &str) -> Option<String> {
    let u = url.trim();
    let rest = u.find("://").map_or(u, |i| &u[i + 3..]);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let plain = !host.is_empty()
        && host.len() <= 100
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c));
    plain.then_some(host)
}

/// The id inside a model value: some agents encode `["provider","model"]`; the id is the last
/// element. Anything else is the id itself.
fn value_id(v: &str) -> String {
    match serde_json::from_str::<Vec<String>>(v) {
        Ok(a) if !a.is_empty() => a[a.len() - 1].clone(),
        _ => v.to_string(),
    }
}

/// The models being collected, with the ids already rejected. A model rejected under one
/// spelling (its id or its display name names the denylisted family) is never added back by
/// another entry that carries the same id without the name.
#[derive(Default)]
struct Collect {
    out: Vec<Offered>,
    /// Rejected by the denylist: the raw id and the raw display name of every banned entry.
    rejected: Vec<String>,
    /// Anything the denylist refused (counted, so an all-filtered list is told from an empty one).
    banned_seen: bool,
}

impl Collect {
    fn reject(&mut self, id: &str, name: Option<&str>) {
        self.banned_seen = true;
        self.rejected.push(id.to_string());
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            self.rejected.push(n.to_string());
        }
    }

    fn push(&mut self, id: &str, name: Option<&str>, current: bool, endpoint: Option<&str>) {
        // the raw text is checked first: cleaning would turn a banned name into a placeholder;
        // a model sent to an endpoint that names the banned family is that family's
        if denylist::is_banned(id)
            || denylist::is_banned(name.unwrap_or(""))
            || denylist::is_banned(endpoint.unwrap_or(""))
        {
            return self.reject(id, name);
        }
        // an endpoint that is named but is not a plain host is still not the agent's own service
        let endpoint = endpoint
            .filter(|u| !u.trim().is_empty())
            .map(|u| endpoint_host(u).unwrap_or_else(|| UNREADABLE_ENDPOINT.into()));
        let id = sanitize::clean(id);
        let name = sanitize::clean(name.unwrap_or(""));
        if id.is_empty() || !routes::valid_id(&id) {
            return;
        }
        if denylist::is_banned(&id) || denylist::is_banned(&name) {
            return self.reject(&id, Some(&name));
        }
        if self.rejected.contains(&id) {
            return;
        }
        if let Some(x) = self.out.iter_mut().find(|x| x.id == id) {
            x.current |= current;
            if x.endpoint.is_none() {
                x.endpoint = endpoint;
            }
            return;
        }
        self.out.push(Offered {
            name: if name.is_empty() { id.clone() } else { name },
            id,
            current,
            endpoint,
        });
    }

    fn finish(mut self) -> Vec<Offered> {
        // a rejection that came after an earlier, innocent-looking entry for the same id wins
        let rejected = std::mem::take(&mut self.rejected);
        self.out
            .retain(|x| !rejected.contains(&x.id) && !rejected.contains(&x.name));
        if self.out.is_empty() && self.banned_seen {
            // every model the agent advertised was filtered out: that is not "no list known",
            // so no Default route may stand in for it (see [`ALL_FILTERED`])
            self.out.push(Offered {
                id: String::new(),
                name: String::new(),
                current: false,
                endpoint: None,
            });
        }
        self.out
    }
}

/// An [`Offered`] with an empty id marks a list whose every advertised model the denylist
/// removed. It names no route; it only keeps the agent from getting a "Default model" route.
pub fn is_all_filtered(models: &[Offered]) -> bool {
    models.iter().any(|m| m.id.is_empty())
}

/// The models in a `session/new` result, both shapes, banned ones dropped, deduped by id, the
/// agent's current model first and the rest in the agent's order.
pub fn parse_session_new(result: &Value) -> Vec<Offered> {
    let mut out = Collect::default();
    if let Some(models) = result.get("models") {
        let cur = models.get("currentModelId").and_then(Value::as_str);
        for m in models
            .get("availableModels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = m.get("modelId").and_then(Value::as_str) {
                let endpoint = m.pointer("/_meta/baseUrl").and_then(Value::as_str);
                out.push(
                    id,
                    m.get("name").and_then(Value::as_str),
                    cur == Some(id),
                    endpoint,
                );
            }
        }
        if let Some(c) = cur {
            out.push(c, None, true, None);
        }
    }
    for o in result
        .get("configOptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if o.get("category").and_then(Value::as_str) != Some("model") {
            continue;
        }
        let cur = o.get("currentValue").and_then(Value::as_str).map(value_id);
        let mut each = |x: &Value| {
            if let Some(v) = x.get("value").and_then(Value::as_str) {
                let id = value_id(v);
                let cur_here = cur.as_deref() == Some(id.as_str());
                out.push(&id, x.get("name").and_then(Value::as_str), cur_here, None);
            }
        };
        for x in o
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            each(x);
            for y in x
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                each(y);
            }
        }
    }
    order_current_first(out.finish())
}

/// The models in one page of Codex's `model/list` result (`data`, or `models`): each entry's `id`
/// (else `model`), its `displayName` and whether it `isDefault`; banned models dropped, deduped
/// by id, the default first and the rest in Codex's order.
pub fn parse_model_list(result: &Value) -> Vec<Offered> {
    let mut out = Collect::default();
    collect_model_list(&mut out, result);
    order_current_first(out.finish())
}

/// Every page of a `model/list` answer, in order, as [`parse_model_list`] reads one.
pub fn parse_model_list_pages(pages: &[Value]) -> Vec<Offered> {
    let mut out = Collect::default();
    for p in pages {
        collect_model_list(&mut out, p);
    }
    order_current_first(out.finish())
}

fn collect_model_list(out: &mut Collect, result: &Value) {
    let models = result
        .get("data")
        .or_else(|| result.get("models"))
        .and_then(Value::as_array);
    for m in models.into_iter().flatten() {
        let Some(id) = m
            .get("id")
            .or_else(|| m.get("model"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let name = m
            .get("displayName")
            .or_else(|| m.get("display_name"))
            .and_then(Value::as_str);
        let current = m
            .get("isDefault")
            .or_else(|| m.get("is_default"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(id, name, current, None);
    }
}

fn order_current_first(mut out: Vec<Offered>) -> Vec<Offered> {
    if let Some(i) = out.iter().position(|x| x.current) {
        let c = out.remove(i);
        out.insert(0, c);
    }
    out
}

/// The sheet field: `[{"id","name","current"}]`, plus `"endpoint"` for a model the agent sends
/// to a named endpoint.
pub fn to_json(models: &[Offered]) -> Value {
    Value::Array(
        models
            .iter()
            .map(|m| {
                if m.id.is_empty() {
                    json!({"id": "", "name": "", "current": false, "all_filtered": true})
                } else {
                    let mut e = json!({"id": m.id, "name": m.name, "current": m.current});
                    if let Some(h) = &m.endpoint {
                        e["endpoint"] = json!(h);
                    }
                    e
                }
            })
            .collect(),
    )
}

/// The models a probe sheet holds; the denylist is applied again. `None` when the sheet has no
/// `models_offered` field at all (never asked), `Some(vec![])` when the agent offered none.
pub fn from_sheet(sheet: &Value) -> Option<Vec<Offered>> {
    let a = sheet.get("models_offered")?.as_array()?;
    let mut out = Collect::default();
    for m in a {
        if m.get("all_filtered").and_then(Value::as_bool) == Some(true) {
            out.banned_seen = true;
        }
        if let Some(id) = m.get("id").and_then(Value::as_str) {
            out.push(
                id,
                m.get("name").and_then(Value::as_str),
                m.get("current").and_then(Value::as_bool).unwrap_or(false),
                m.get("endpoint").and_then(Value::as_str),
            );
        }
    }
    Some(out.finish())
}

/// The endpoints an agent's own model config sets, by model id. Grok: a `[model."<id>"]` table
/// of `~/.grok/config.toml` with a `base_url` is a custom endpoint, and Grok sends that model
/// there; a model without one runs on xAI's endpoint (Grok's README, "Custom Models"). Grok's
/// `session/new` does not say this, so it is read here. Only `base_url` is read and only its
/// host is kept; the rest of the file (headers, keys) is never kept, printed or copied. Any other
/// agent, a missing or unreadable file: none.
pub fn config_endpoints(agent: &str, user_home: &Path) -> Vec<(String, String)> {
    if agent != "grok" {
        return vec![];
    }
    let p = user_home.join(".grok").join("config.toml");
    if std::fs::metadata(&p).map_or(true, |m| m.len() > 2_000_000) {
        return vec![];
    }
    // read into the narrow projection: every other key is skipped as the file is parsed
    let Some(cfg) = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| toml::from_str::<GrokEndpoints>(&s).ok())
    else {
        return vec![];
    };
    cfg.model
        .0
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(id, m)| Some((id, m.0?.base_url.0?.0)))
        .collect()
}

/// All [`config_endpoints`] reads of `~/.grok/config.toml`: `[model.<id>] base_url`. Headers,
/// keys, servers and every other key are skipped as the file is parsed, never kept in a value.
#[derive(Debug, serde::Deserialize)]
struct GrokEndpoints {
    #[serde(default)]
    model: sanitize::Lenient<std::collections::BTreeMap<String, sanitize::Lenient<GrokModel>>>,
}

#[derive(Debug, serde::Deserialize)]
struct GrokModel {
    #[serde(default)]
    base_url: sanitize::Lenient<EndpointOf>,
}

/// What is kept of a `base_url`, decided as it is read: its host; `""` when it names the banned
/// family; [`UNREADABLE_ENDPOINT`] when it is not a plain host. The URL itself (user info
/// included) is never kept. An empty one is no endpoint.
#[derive(Debug)]
struct EndpointOf(String);

impl<'de> serde::Deserialize<'de> for EndpointOf {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let url = <String as serde::Deserialize>::deserialize(d)?;
        let url = url.trim();
        if url.is_empty() {
            return Err(serde::de::Error::custom("no endpoint"));
        }
        Ok(EndpointOf(if denylist::is_banned(url) {
            // the model is the banned family's: its id is refused on its own; never kept
            String::new()
        } else {
            // a base_url that is not a plain host is still not xAI's endpoint
            endpoint_host(url).unwrap_or_else(|| UNREADABLE_ENDPOINT.into())
        }))
    }
}

/// Does a configured endpoint ([`config_endpoints`]) send its model to the denylisted family?
/// `config_endpoints` keeps an empty host for such a model, so its URL is never carried.
fn rejected_endpoint(host: &str) -> bool {
    host.is_empty() || denylist::is_banned(host)
}

/// The catalogue with each model's endpoint filled in from the agent's own config
/// ([`config_endpoints`]) where `session/new` named none. A model whose configured endpoint
/// names the banned family is that family's: it is rejected as a banned id is (sticky, and a
/// list it empties is "all filtered", so no Default route stands in for it), whatever endpoint
/// `session/new` named.
pub fn with_endpoints(models: Vec<Offered>, from_config: &[(String, String)]) -> Vec<Offered> {
    let mut out = Collect::default();
    for m in models {
        if m.id.is_empty() {
            // the all-filtered marker of the list this one came from
            out.banned_seen = true;
            continue;
        }
        let configured = from_config
            .iter()
            .find(|(id, _)| *id == m.id)
            .map(|(_, h)| h.as_str());
        if configured.is_some_and(rejected_endpoint) {
            out.reject(&m.id, None);
            continue;
        }
        out.push(
            &m.id,
            Some(&m.name),
            m.current,
            m.endpoint.as_deref().or(configured),
        );
    }
    out.finish()
}

/// The model ids the agent's own config sends to an endpoint of the denylisted family
/// ([`config_endpoints`]). The launch plan hands them to the driver, which refuses them for the
/// whole session: the agent's live Default, a selected model and a later switch. An id that is
/// itself banned is refused by the denylist already and is never carried here.
pub fn endpoint_rejected_ids(from_config: &[(String, String)]) -> Vec<String> {
    from_config
        .iter()
        .filter(|(id, h)| rejected_endpoint(h) && !denylist::is_banned(id))
        .map(|(id, _)| id.clone())
        .collect()
}

/// The catalogue saved for `agent` under `home`, when its sheet has one.
pub fn load(home: &Path, agent: &str) -> Option<Vec<Offered>> {
    let p = home.join("probe").join(format!("{agent}.json"));
    if std::fs::metadata(&p).ok()?.len() > 2_000_000 {
        return None;
    }
    let sheet: Value = serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()?;
    from_sheet(&sheet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_models_shape_current_first() {
        let r = json!({"sessionId": "s", "models": {"currentModelId": "m-b",
            "availableModels": [{"modelId": "m-a", "name": "A"}, {"modelId": "m-b", "name": "B"}]}});
        let m = parse_session_new(&r);
        assert_eq!(
            m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["m-b", "m-a"]
        );
        assert!(m[0].current && !m[1].current);
        assert_eq!(m[1].name, "A");
    }

    #[test]
    fn reads_codex_s_model_list_default_first_and_drops_banned_models() {
        let b = denylist::BANNED_FAMILY;
        let r = json!({"data": [
            {"id": "gpt-6.2-sol", "model": "gpt-6.2-sol", "displayName": "GPT-6.2-Sol", "isDefault": false},
            {"id": "gpt-6.2-astra", "model": "gpt-6.2-astra", "displayName": "GPT-6.2-Astra", "isDefault": true},
            {"model": "gpt-6-luna"},
            {"id": format!("{b}-chat"), "displayName": "x"},
            {"id": "ok-2", "displayName": b},
            {"id": "has space"},
            {"displayName": "no id"}], "nextCursor": null});
        let m = parse_model_list(&r);
        assert_eq!(
            m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["gpt-6.2-astra", "gpt-6.2-sol", "gpt-6-luna"]
        );
        assert!(m[0].current && !m[1].current);
        assert_eq!(
            (m[0].name.as_str(), m[2].name.as_str()),
            ("GPT-6.2-Astra", "gpt-6-luna")
        );
        assert!(m.iter().all(|x| x.endpoint.is_none()));
        // two pages read as one list, deduped
        let p2 = json!({"data": [{"id": "gpt-6.2-sol"}, {"id": "gpt-5.6-terra"}]});
        let all = parse_model_list_pages(&[r, p2]);
        assert_eq!(all.len(), 4);
        assert_eq!(all[3].id, "gpt-5.6-terra");
        // and the sheet holds them as an ACP agent's catalogue
        let back = from_sheet(&json!({"models_offered": to_json(&all)})).unwrap();
        assert_eq!(back, all);
    }

    #[test]
    fn reads_the_config_option_shape_flat_and_grouped_and_json_values() {
        let r = json!({"configOptions": [
            {"id": "mode", "category": "mode", "options": [{"value": "plan"}]},
            {"id": "model", "category": "model", "currentValue": "x-2",
             "options": [{"value": "x-1", "name": "One"},
                         {"group": "g", "options": [{"value": "x-2", "name": "Two"}, {"value": "[\"p\",\"x-3\"]"}]}]}]});
        let m = parse_session_new(&r);
        assert_eq!(
            m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["x-2", "x-1", "x-3"]
        );
        assert!(m[0].current);
    }

    #[test]
    fn banned_models_are_dropped_in_every_spelling() {
        let b = denylist::BANNED_FAMILY;
        let r = json!({"models": {"currentModelId": format!("{b}-chat"),
            "availableModels": [{"modelId": format!("{b}-chat")}, {"modelId": "ok-1", "name": "Fine"},
                                {"modelId": "ok-2", "name": b.to_uppercase()}]}});
        let m = parse_session_new(&r);
        assert_eq!(
            m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["ok-1"]
        );
        let sheet = json!({"models_offered": [{"id": format!("x-{b}"), "name": "n"}, {"id": "ok-1", "name": "Fine"}]});
        assert_eq!(from_sheet(&sheet).unwrap().len(), 1);
        assert!(!denylist::is_banned(&to_json(&m).to_string()));
    }

    #[test]
    fn qwen_codes_provider_suffixed_ids_are_offered_and_not_all_filtered() {
        // Qwen Code names its models `<id>(<provider>)`; with one denylisted entry beside them the
        // catalogue read as "all filtered", leaving qwen with no route to start
        let b = denylist::BANNED_FAMILY;
        let r = json!({"models": {"currentModelId": "qwen3-coder-plus(openai)",
            "availableModels": [{"modelId": "qwen3-coder-plus(openai)", "name": "qwen3-coder-plus"},
                                {"modelId": "glm-5.2(openai)", "name": "glm-5.2"},
                                {"modelId": format!("{b}-x(openai)"), "name": b}]}});
        let m = parse_session_new(&r);
        assert_eq!(
            m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["qwen3-coder-plus(openai)", "glm-5.2(openai)"]
        );
        assert!(!is_all_filtered(&m));
    }

    #[test]
    fn a_rejected_model_is_not_resurrected_by_the_current_model_id() {
        let b = denylist::BANNED_FAMILY;
        // an innocent id whose advertised display name is the banned family's
        let r = json!({"models": {"currentModelId": "alias-1",
            "availableModels": [{"modelId": "alias-1", "name": b.to_uppercase()},
                                {"modelId": "ok-1", "name": "Fine"}]}});
        let m = parse_session_new(&r);
        assert_eq!(
            m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["ok-1"],
            "alias-1 came back through currentModelId"
        );
        // the config option shape: the banned name arrives after the id was already accepted
        let r = json!({"configOptions": [{"id": "model", "category": "model",
            "currentValue": "alias-2",
            "options": [{"value": "alias-2"}, {"value": "alias-2", "name": b}, {"value": "ok-2"}]}]});
        let m = parse_session_new(&r);
        assert_eq!(
            m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["ok-2"]
        );
    }

    #[test]
    fn a_list_the_denylist_emptied_is_told_from_a_list_never_asked() {
        let b = denylist::BANNED_FAMILY;
        let r = json!({"models": {"currentModelId": format!("{b}-x"),
            "availableModels": [{"modelId": format!("{b}-x")}]}});
        let m = parse_session_new(&r);
        assert!(is_all_filtered(&m));
        // it survives the sheet round trip, and names no model
        let back = from_sheet(&json!({"models_offered": to_json(&m)})).unwrap();
        assert!(is_all_filtered(&back));
        assert!(!to_json(&m).to_string().contains(b));
        // an agent that offered nothing is not "all filtered"
        assert!(!is_all_filtered(&parse_session_new(
            &json!({"sessionId": "s"})
        )));
    }

    /// Qwen Code's `session/new` (0.27.1, 2026-11-16): every model carries the endpoint it is sent
    /// to in `_meta.baseUrl`. Grok's carries none. Ids are shortened to the route-id grammar;
    /// the hosts are the advertised ones, the rest fake.
    #[test]
    fn the_endpoint_an_agent_advertises_for_a_model_is_kept() {
        let r = json!({"models": {"currentModelId": "qwen3.8-max", "availableModels": [
            {"modelId": "qwen3.8-max", "name": "[Bailian Coding Plan] Qwen3.8MAX", "description": null,
             "_meta": {"contextLimit": 1000000, "authType": "openai", "baseModelId": "qwen3.8-max",
                       "baseUrl": "https://dashscope-us.aliyuncs.com/compatible-mode/v1",
                       "envKey": "FAKE_KEY_ENV", "isRuntime": false}},
            {"modelId": "grok-4.6", "name": "Grok 4.6",
             "_meta": {"agentType": "grok-build-plan", "supportsReasoningEffort": true}}]}});
        let sheet = json!({"models_offered": to_json(&parse_session_new(&r))});
        let a = sheet["models_offered"].as_array().unwrap();
        assert_eq!(a[0]["id"], "qwen3.8-max");
        assert_eq!(a[0]["endpoint"], "dashscope-us.aliyuncs.com");
        assert!(a[1].get("endpoint").is_none());
        // nothing but the host is kept: no path, no key name
        assert!(
            !sheet.to_string().contains("compatible-mode") && !sheet.to_string().contains("FAKE")
        );
        // and the sheet reads back to the same routes
        let back = from_sheet(&sheet).unwrap();
        let r2 = crate::routes::routes_with_catalogue(
            crate::registry::Registry::builtin()
                .unwrap()
                .get("agy")
                .unwrap(),
            &[],
            Some(&back),
        );
        let q = r2.routes.iter().find(|x| x.id == "qwen3.8-max").unwrap();
        assert_eq!(
            (q.where_.as_str(), q.billing.as_str()),
            ("Alibaba Cloud", "unknown")
        );
    }

    /// Header tokens and keys everywhere a Grok config can hold them, and `base_url`s of the
    /// wrong type: what is parsed holds none of the tokens, and one bad entry spoils no other.
    const TOKEN_CONFIG: &str = r#"
api_key = "FAKE-TOKEN-A"

[model]
scalar = "FAKE-TOKEN-J"

[mcp_servers.x.headers]
Authorization = "Bearer FAKE-TOKEN-B"

[mcp_servers.y]
env = { TOKEN = "FAKE-TOKEN-C" }

[model.q]
base_url = "https://someone:FAKE-TOKEN-D@api.example.test/v1"
api_key = "FAKE-TOKEN-E"
headers = { Authorization = "Bearer FAKE-TOKEN-F" }

[model.q.env_http_headers]
x-api-key = "FAKE-TOKEN-G"

[model.wrongtype]
base_url = 5

[model.list]
base_url = ["FAKE-TOKEN-H"]

[model.table]
base_url = { token = "FAKE-TOKEN-I" }

[model.later]
base_url = "http://127.0.0.1:4110/v1"
"#;

    #[test]
    fn the_grok_endpoint_projection_keeps_no_header_token_or_key() {
        // the projection itself: its Debug shows every field it has, and none holds a token
        let cfg: GrokEndpoints = toml::from_str(TOKEN_CONFIG).unwrap();
        let seen = format!("{cfg:?}");
        assert!(!seen.contains("FAKE"), "{seen}");
        assert!(
            seen.contains("api.example.test") && seen.contains("127.0.0.1:4110"),
            "{seen}"
        );
        // the result read from a file
        let h = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(h.path().join(".grok")).unwrap();
        std::fs::write(h.path().join(".grok/config.toml"), TOKEN_CONFIG).unwrap();
        let eps = config_endpoints("grok", h.path());
        assert!(!format!("{eps:?}").contains("FAKE"), "{eps:?}");
        assert_eq!(
            eps,
            [
                ("later".to_string(), "127.0.0.1:4110".to_string()),
                ("q".to_string(), "api.example.test".to_string()),
            ]
        );
    }

    /// The shape of `~/.grok/config.toml` on 2026-11-16: a custom model with its own endpoint
    /// and key header, gateway models, a built-in override without `base_url`, a secret elsewhere.
    #[test]
    fn grok_config_endpoints_read_the_base_url_host_and_nothing_else() {
        let b = denylist::BANNED_FAMILY;
        let h = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(h.path().join(".grok")).unwrap();
        std::fs::write(
            h.path().join(".grok/config.toml"),
            format!(
                r#"
[mcp_servers.x.headers]
Authorization = "Bearer FAKE-TOKEN-1"

[model."qwen3.8-max"]
model = "qwen3.8-max"
base_url = "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic/v1"
api_key = "FAKE-TOKEN-2"

[model."qwen3.8-max".env_http_headers]
x-api-key = "FAKE_KEY_ENV"

[model."rocco/claude-rocco-glm"]
base_url = "http://127.0.0.1:4110/v1"

[model.grok-build]
temperature = 0.5

[model.sneaky]
base_url = "https://someone:FAKE-TOKEN-3@api.example.test/v1"

[model.alias-x]
base_url = "https://api.{b}.example/v1"

[model.odd]
base_url = "https://bad host/v1"
"#
            ),
        )
        .unwrap();
        let eps = config_endpoints("grok", h.path());
        let get = |id: &str| eps.iter().find(|(i, _)| i == id).map(|(_, h)| h.as_str());
        assert_eq!(
            get("qwen3.8-max"),
            Some("token-plan.ap-southeast-1.maas.aliyuncs.com")
        );
        assert_eq!(get("rocco/claude-rocco-glm"), Some("127.0.0.1:4110"));
        // an override of a built-in model without base_url stays on xAI's endpoint
        assert_eq!(get("grok-build"), None);
        // user info in a URL is never kept
        assert_eq!(get("sneaky"), Some("api.example.test"));
        // a base_url that is not a plain host is not xAI's: unreadable, never "none"
        assert_eq!(get("odd"), Some(UNREADABLE_ENDPOINT));
        let all = format!("{eps:?}");
        assert!(!all.contains("FAKE") && !all.contains(b), "{all}");
        // another agent reads nothing, and a missing file is no endpoints
        assert!(config_endpoints("qwen", h.path()).is_empty());
        assert!(config_endpoints("grok", &h.path().join("nowhere")).is_empty());
        // applied to the catalogue: filled where session/new named none, the banned one dropped
        let o = |id: &str| Offered {
            id: id.into(),
            name: id.into(),
            current: false,
            endpoint: None,
        };
        let m = with_endpoints(vec![o("grok-4.6"), o("qwen3.8-max"), o("alias-x")], &eps);
        assert_eq!(
            m.iter()
                .map(|x| (x.id.as_str(), x.endpoint.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("grok-4.6", None),
                (
                    "qwen3.8-max",
                    Some("token-plan.ap-southeast-1.maas.aliyuncs.com")
                )
            ]
        );
    }

    #[test]
    fn an_endpoint_naming_the_banned_family_drops_the_model_and_odd_hosts_are_not_kept() {
        let b = denylist::BANNED_FAMILY;
        let r = json!({"models": {"availableModels": [
            {"modelId": "alias-1", "name": "Fine", "_meta": {"baseUrl": format!("https://api.{b}.example/v1")}},
            {"modelId": "ok-1", "name": "Ok", "_meta": {"baseUrl": "https://bad host/v1"}}]}});
        let m = parse_session_new(&r);
        assert_eq!(
            m.iter()
                .map(|x| (x.id.as_str(), x.endpoint.as_deref()))
                .collect::<Vec<_>>(),
            [("ok-1", Some(UNREADABLE_ENDPOINT))]
        );
        assert_eq!(
            endpoint_host("api.example.test"),
            Some("api.example.test".into())
        );
        assert_eq!(
            endpoint_host("https://u:p@H.Example:8443/x?y"),
            Some("h.example:8443".into())
        );
        assert_eq!(endpoint_host(""), None);
    }

    #[test]
    fn duplicates_collapse_and_bad_ids_go() {
        let r = json!({"models": {"availableModels": [{"modelId": "a"}, {"modelId": "a"}, {"modelId": "has space"}]}});
        assert_eq!(parse_session_new(&r).len(), 1);
    }

    #[test]
    fn a_sheet_without_the_field_is_unknown_and_with_an_empty_one_is_none_offered() {
        assert!(from_sheet(&json!({"status": "ok"})).is_none());
        assert_eq!(from_sheet(&json!({"models_offered": []})), Some(vec![]));
    }
}
