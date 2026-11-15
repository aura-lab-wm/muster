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

fn push(out: &mut Vec<Offered>, id: &str, name: Option<&str>, current: bool) {
    // the raw text is checked first: cleaning would turn a banned name into a placeholder
    if denylist::is_banned(id) || denylist::is_banned(name.unwrap_or("")) {
        return;
    }
    let id = sanitize::clean(id);
    let name = sanitize::clean(name.unwrap_or(""));
    if id.is_empty()
        || !routes::valid_id(&id)
        || denylist::is_banned(&id)
        || denylist::is_banned(&name)
    {
        return;
    }
    if let Some(x) = out.iter_mut().find(|x| x.id == id) {
        x.current |= current;
        return;
    }
    out.push(Offered {
        name: if name.is_empty() { id.clone() } else { name },
        id,
        current,
    });
}

/// The models in a `session/new` result, both shapes, banned ones dropped, deduped by id, the
/// agent's current model first and the rest in the agent's order.
pub fn parse_session_new(result: &Value) -> Vec<Offered> {
    let mut out: Vec<Offered> = Vec::new();
    if let Some(models) = result.get("models") {
        let cur = models.get("currentModelId").and_then(Value::as_str);
        for m in models
            .get("availableModels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = m.get("modelId").and_then(Value::as_str) {
                push(
                    &mut out,
                    id,
                    m.get("name").and_then(Value::as_str),
                    cur == Some(id),
                );
            }
        }
        if let Some(c) = cur {
            push(&mut out, c, None, true);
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
                push(
                    &mut out,
                    &id,
                    x.get("name").and_then(Value::as_str),
                    cur_here,
                );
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
            .map(|m| json!({"id": m.id, "name": m.name, "current": m.current}))
            .collect(),
    )
}

/// The models a probe sheet holds; the denylist is applied again. `None` when the sheet has no
/// `models_offered` field at all (never asked), `Some(vec![])` when the agent offered none.
pub fn from_sheet(sheet: &Value) -> Option<Vec<Offered>> {
    let a = sheet.get("models_offered")?.as_array()?;
    let mut out = Vec::new();
    for m in a {
        if let Some(id) = m.get("id").and_then(Value::as_str) {
            push(
                &mut out,
                id,
                m.get("name").and_then(Value::as_str),
                m.get("current").and_then(Value::as_bool).unwrap_or(false),
            );
        }
    }
    Some(out)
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
