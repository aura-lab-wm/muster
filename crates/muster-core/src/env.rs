//! Environment variables under the product's names, with the earlier names as a fallback.
//!
//! Every variable is `MUSTER_<NAME>`. For one release the same variable under its earlier prefix
//! `AURA_<NAME>` is read when the new one is unset. This is the only place that knows the old
//! prefix; every read of a `MUSTER_*` variable goes through it.

use std::ffi::OsString;

const NEW_PREFIX: &str = "MUSTER_";
const OLD_PREFIX: &str = "AURA_";

/// The value of `name` (a `MUSTER_*` variable), or, when it is unset, of the same name under the
/// earlier `AURA_` prefix. A variable that is set but empty counts as set.
pub fn var_os(name: &str) -> Option<OsString> {
    var_os_with(name, |k| std::env::var_os(k))
}

/// Like [`var_os`], as a string. `Err` when neither is set or the value is not Unicode.
pub fn var(name: &str) -> Result<String, std::env::VarError> {
    match var_os(name) {
        Some(v) => v.into_string().map_err(std::env::VarError::NotUnicode),
        None => Err(std::env::VarError::NotPresent),
    }
}

fn var_os_with(name: &str, get: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    if let Some(v) = get(name) {
        return Some(v);
    }
    let rest = name.strip_prefix(NEW_PREFIX)?;
    get(&format!("{OLD_PREFIX}{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup<'a>(m: &'a HashMap<&str, &str>) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |k| m.get(k).map(OsString::from)
    }

    #[test]
    fn the_new_name_is_read() {
        let m = HashMap::from([("MUSTER_X", "new")]);
        assert_eq!(var_os_with("MUSTER_X", lookup(&m)), Some("new".into()));
    }

    #[test]
    fn the_old_name_is_read_when_the_new_one_is_unset() {
        let m = HashMap::from([("AURA_X", "old")]);
        assert_eq!(var_os_with("MUSTER_X", lookup(&m)), Some("old".into()));
    }

    #[test]
    fn the_new_name_wins_over_the_old_one_even_when_empty() {
        let m = HashMap::from([("MUSTER_X", "new"), ("AURA_X", "old")]);
        assert_eq!(var_os_with("MUSTER_X", lookup(&m)), Some("new".into()));
        let m = HashMap::from([("MUSTER_X", ""), ("AURA_X", "old")]);
        assert_eq!(var_os_with("MUSTER_X", lookup(&m)), Some("".into()));
    }

    #[test]
    fn neither_set_is_none_and_other_prefixes_have_no_fallback() {
        let m = HashMap::from([("AURA_X", "old")]);
        assert_eq!(var_os_with("MUSTER_Y", lookup(&m)), None);
        assert_eq!(var_os_with("OTHER_X", lookup(&m)), None);
    }

    #[test]
    fn the_real_environment_is_read_under_both_names() {
        // Names unique to this test: nothing else reads them.
        std::env::set_var("AURA_ENV_TEST_ONLY", "old");
        assert_eq!(var("MUSTER_ENV_TEST_ONLY").as_deref(), Ok("old"));
        std::env::set_var("MUSTER_ENV_TEST_ONLY", "new");
        assert_eq!(var("MUSTER_ENV_TEST_ONLY").as_deref(), Ok("new"));
        std::env::remove_var("MUSTER_ENV_TEST_ONLY");
        std::env::remove_var("AURA_ENV_TEST_ONLY");
        assert!(var("MUSTER_ENV_TEST_ONLY").is_err());
    }
}
