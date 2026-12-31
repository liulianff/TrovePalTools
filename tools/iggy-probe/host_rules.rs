//! Shared schema for offline host responses. Only the player owns live state.
use super::values;
use serde_json::Value as J;

pub const INITIAL: &str = "start";
pub const MAX_RULES: usize = 128;

pub fn valid(row: &J) -> bool {
    let Some(o) = row.as_object() else {
        return false;
    };
    let text = |key: &str, n| {
        row[key]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= n && !s.contains('\0'))
    };
    o.keys().all(|k| {
        matches!(
            k.as_str(),
            "name"
                | "value"
                | "args"
                | "index"
                | "equals"
                | "fields"
                | "state"
                | "next"
                | "enabled"
        )
    }) && text("name", 256)
        && row.get("value").is_some_and(values::valid)
        && ["state", "next"]
            .iter()
            .all(|k| !o.contains_key(*k) || text(k, 64))
        && row.get("enabled").is_none_or(J::is_boolean)
        && row
            .get("fields")
            .is_none_or(|v| v.is_array() && values::valid(v))
        && row
            .get("args")
            .is_none_or(|v| v.as_array().is_some_and(|a| a.iter().all(values::valid)))
        && match (row.get("index"), row.get("equals")) {
            (None, None) => true,
            (Some(i), Some(v)) => {
                !o.contains_key("args") && i.as_u64().is_some_and(|i| i < 32) && values::valid(v)
            }
            _ => false,
        }
}
pub fn valid_list(rows: &[J]) -> bool {
    rows.len() <= MAX_RULES
        && rows.iter().all(valid)
        && serde_json::to_vec(rows).is_ok_and(|b| b.len() <= 24000)
}
pub fn eligible(row: &J, name: &str, state: &str, n: usize) -> bool {
    row["enabled"] != false
        && row["name"] == name
        && row.get("state").is_none_or(|s| s == state)
        && row["args"].as_array().is_none_or(|a| a.len() == n)
        && row["index"].as_u64().is_none_or(|i| i < n as u64)
}
pub fn shape(row: &J) -> J {
    if let Some(fields) = row.get("fields") {
        return fields.clone();
    }
    if let Some(i) = row["index"].as_u64().filter(|i| *i < 32) {
        let mut a = vec![J::Null; i as usize + 1];
        a[i as usize] = row["equals"].clone();
        return J::Array(a);
    }
    row["args"].clone()
}
pub fn matches_args(expected: &J, actual: &[J]) -> bool {
    expected.is_null()
        || expected.as_array().is_some_and(|args| {
            args.len() == actual.len() && args.iter().zip(actual).all(|(a, b)| values::same(a, b))
        })
}
pub fn matches(row: &J, args: &[J]) -> bool {
    matches_args(&row["args"], args)
        && row["index"].as_u64().is_none_or(|i| {
            args.get(i as usize)
                .is_some_and(|a| values::same(&row["equals"], a))
        })
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn reject_invalid_combinations() {
        for r in [
            json!({"name":"f","index":0,"value":null}),
            json!({"name":"f","args":[],"index":0,"equals":null,"value":true}),
            json!({"name":"f","state":"","value":1}),
            json!({"name":"f","enabled":1,"value":2}),
            json!({"name":"f","typo":"x","value":true}),
        ] {
            assert!(!valid(&r))
        }
        assert!(!valid_list(&vec![json!({"name":"f","value":true}); 129]));
    }
    #[test]
    fn typed_conditions_and_state() {
        let mut r = json!({"name":"f","state":"start","index":1,"equals":null,"value":false});
        assert!(valid(&r) && eligible(&r, "f", INITIAL, 2));
        assert!(!eligible(&r, "f", "other", 2));
        assert!(!eligible(&r, "f", INITIAL, 1));
        assert!(matches(&r, &[json!(1), J::Null]));
        assert!(!matches(&r, &[json!(1), json!({"$iggy":"undefined"})]));
        r["enabled"] = json!(false);
        assert!(!eligible(&r, "f", INITIAL, 2));
    }
}
