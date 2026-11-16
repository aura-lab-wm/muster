//! The models an ACP agent says it offers. `session/new` returns them (`models.availableModels`
//! and `currentModelId`, or a config option with category `model`); aura reads them without ever
//! sending a prompt, keeps them in the agent's probe sheet (`models_offered`) and builds routes
//! from them. The denylist is applied on the way in and again when routes are built.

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

    fn push(&mut self, id: &str, name: Option<&str>, current: bool) {
        // the raw text is checked first: cleaning would turn a banned name into a placeholder
        if denylist::is_banned(id) || denylist::is_banned(name.unwrap_or("")) {
            return self.reject(id, name);
        }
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
            return;
        }
        self.out.push(Offered {
            name: if name.is_empty() { id.clone() } else { name },
            id,
            current,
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
                out.push(id, m.get("name").and_then(Value::as_str), cur == Some(id));
            }
        }
        if let Some(c) = cur {
            out.push(c, None, true);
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
                out.push(&id, x.get("name").and_then(Value::as_str), cur_here);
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
    let mut out = out.finish();
    if let Some(i) = out.iter().position(|x| x.current) {
        let c = out.remove(i);
        out.insert(0, c);
    }
    out
}

/// The sheet field: `[{"id","name","current"}]`.
pub fn to_json(models: &[Offered]) -> Value {
    Value::Array(
        models
            .iter()
            .map(|m| {
                if m.id.is_empty() {
                    json!({"id": "", "name": "", "current": false, "all_filtered": true})
                } else {
                    json!({"id": m.id, "name": m.name, "current": m.current})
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
            );
        }
    }
    Some(out.finish())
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
