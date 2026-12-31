//! Declarative inspector presets. This module never dispatches worker commands.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Pack {
    pub version: u32,
    pub name: String,
    pub functions: BTreeMap<String, Function>,
    #[serde(default)]
    pub groups: Vec<Group>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Function {
    pub params: Vec<String>,
    pub returns: String,

    #[serde(default)]
    pub names: Vec<String>,

    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,

    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub help: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example: Option<Vec<J>>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Group {
    pub fields: Vec<InputSpec>,
    pub actions: Vec<Action>,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub percent: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct InputSpec {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub ty: String,

    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub placeholder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_most: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_utf16: Option<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Action {
    pub label: String,
    pub steps: Vec<Step>,
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enter_callback: Option<String>,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Condition {
    NoTab,
    Inactive,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Step {
    pub invoke: String,
    #[serde(default)]
    pub args: Vec<J>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<Condition>,
    #[serde(default)]
    pub optional: bool,

    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub expect: Option<J>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    pub expect_callback: Option<String>,
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<J>, D::Error> {
    J::deserialize(d).map(Some)
}
pub(super) fn tr(s: &str) -> String {
    s.strip_prefix('@')
        .map(label)
        .unwrap_or_else(|| s.to_owned())
}
pub(super) fn builtin(scene: &str) -> Pack {
    let mut data: J = serde_json::from_str(include_str!("presets.json")).unwrap();
    let entry = if data.get(scene).is_some() {
        scene
    } else {
        "custom"
    };
    serde_json::from_value(data[entry].take()).unwrap()
}
fn field_ref(v: &J) -> Option<&str> {
    v.as_object()
        .filter(|o| o.len() == 1)?
        .get("field")?
        .as_str()
}
fn fits(ty: &str, v: &J) -> bool {
    valid_value(v)
        && match ty {
            "String" => v.is_string(),
            "Boolean" => v.is_boolean(),
            "int" => v.as_i64().is_some_and(|x| i32::try_from(x).is_ok()),
            "uint" => v.as_u64().is_some_and(|x| u32::try_from(x).is_ok()),
            "Number" => v.is_number(),
            "Array" => v.is_array() || v.is_null() || undefined(v),
            "Object" | "*" => true,
            _ => false,
        }
}
impl Function {
    pub fn matches(&self, f: &J) -> bool {
        f["ambiguous"] != true
            && f["observed"] != true
            && f["returns"] == self.returns
            && f["params"].as_array().is_some_and(|ps| {
                ps.len() >= self.params.len()
                    && ps[self.params.len()..]
                        .iter()
                        .all(|p| p.get("default").is_some())
                    && self.params.iter().zip(ps).all(|(ty, p)| p["type"] == *ty)
                    && self
                        .names
                        .iter()
                        .zip(ps)
                        .all(|(n, p)| n.is_empty() || p["name"] == *n)
            })
    }
}
pub(super) fn accepts(ps: &[J], n: usize) -> bool {
    n <= ps.len() && ps[n..].iter().all(|p| p.get("default").is_some())
}
pub(super) const LIMIT: usize = 128 * 1024;
impl Pack {
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.len() > LIMIT {
            return Err(label("badLimit"));
        }
        let pack: Self =
            serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
        pack.validate()?;
        Ok(pack)
    }
    fn validate(&self) -> Result<(), String> {
        let bad = || label("invalidPack");
        if self.version != 1
            || self.name.trim().is_empty()
            || self.functions.len() > 256
            || self.groups.len() > 32
        {
            return Err(bad());
        }
        let mut ids = HashSet::new();
        for (n, f) in &self.functions {
            let len = f.params.len();
            if n.is_empty()
                || n.len() > 256
                || n.contains('\0')
                || len > 32
                || f.returns.is_empty()
                || f.returns == "?"
                || [f.labels.len(), f.help.len(), f.names.len()]
                    .iter()
                    .any(|&x| x > len)
                || f.params.iter().any(|t| !directory::supported(t))
                || f.example.as_ref().is_some_and(|a| {
                    a.len() > len || a.iter().zip(&f.params).any(|(v, t)| !fits(t, v))
                })
            {
                return Err(format!("{} · {n}", bad()));
            }
        }
        for g in &self.groups {
            if g.actions.is_empty()
                || g.actions.len() > 8
                || g.fields.len() > 8
                || g.percent && (g.fields.len() != 2 || g.fields.iter().any(|f| f.ty != "int"))
            {
                return Err(bad());
            }
            for f in &g.fields {
                if f.id.is_empty()
                    || !ids.insert(f.id.as_str())
                    || !directory::supported(&f.ty)
                    || f.label.is_empty()
                    || f.min.zip(f.max).is_some_and(|(a, b)| a > b)
                {
                    return Err(bad());
                }
            }
        }
        for g in &self.groups {
            for f in &g.fields {
                if f.at_most
                    .as_ref()
                    .is_some_and(|id| !ids.contains(id.as_str()))
                {
                    return Err(bad());
                }
            }
            for a in &g.actions {
                if a.label.is_empty()
                    || a.steps.is_empty()
                    || a.steps.len() > 32
                    || a.required.iter().any(|id| !ids.contains(id.as_str()))
                {
                    return Err(bad());
                }
                for s in &a.steps {
                    let f = self
                        .functions
                        .get(&s.invoke)
                        .ok_or_else(|| format!("{} · {}", bad(), s.invoke))?;
                    if s.expect_callback
                        .as_ref()
                        .is_some_and(|n| n.trim().is_empty() || n.len() > 256)
                        || s.args.len() > f.params.len()
                        || s.args.iter().zip(&f.params).any(|(arg, t)| {
                            field_ref(arg).is_some_and(|id| {
                                let ty = self
                                    .groups
                                    .iter()
                                    .flat_map(|g| &g.fields)
                                    .find(|v| v.id == id)
                                    .map(|v| v.ty.as_str());
                                !(ty == Some(t.as_str())
                                    || matches!(t.as_str(), "*" | "Object")
                                    || (t == "Number" && matches!(ty, Some("int" | "uint"))))
                            })
                        })
                        || s.fill.as_ref().is_some_and(|id| !ids.contains(id.as_str()))
                        || s.args
                            .iter()
                            .chain(&s.expect)
                            .filter_map(field_ref)
                            .any(|id| !ids.contains(id))
                        || s.args
                            .iter()
                            .zip(&f.params)
                            .any(|(v, t)| field_ref(v).is_none() && !fits(t, v))
                        || s.expect.as_ref().is_some_and(|v| !valid_value(v))
                    {
                        return Err(format!("{} · {}", bad(), s.invoke));
                    }
                }
                let last = a.steps.last().unwrap();
                if last.optional
                    || last.when.is_some()
                    || a.enter_callback.as_ref().is_some_and(|cb| {
                        cb.trim().is_empty()
                            || last.expect.is_none()
                            || self.functions[&last.invoke].returns != "String"
                    })
                {
                    return Err(bad());
                }
            }
        }
        Ok(())
    }
    pub fn compatible(&self, s: &Step, cat: &[J]) -> bool {
        cat.iter().any(|f| {
            f["name"] == s.invoke
                && self.functions[&s.invoke].matches(f)
                && accepts(f["params"].as_array().unwrap(), s.args.len())
        })
    }
    pub fn mismatch<'a>(&self, a: &'a Action, cat: &[J]) -> Option<&'a str> {
        a.steps
            .iter()
            .find(|s| !s.optional && !self.compatible(s, cat))
            .map(|s| s.invoke.as_str())
    }
}
pub(super) struct Call {
    pub name: String,
    pub args: J,
    pub expect: Option<J>,
    pub fill: Option<String>,
    pub expect_callback: Option<String>,
}
pub(super) fn observed_callback(records: &VecDeque<J>, reply: &J, name: &str) -> bool {
    reply["id"].is_u64()
        && reply["session"].is_u64()
        && records.iter().rev().any(|r| {
            r["session"] == reply["session"]
                && r["parent"] == reply["id"]
                && r["dir"] == "SWF → Rust"
                && r["name"] == name
                && r["error"].is_null()
        })
}
pub(super) struct Flow {
    pub calls: VecDeque<Call>,
    pub callback: Option<String>,
}
impl InputSpec {
    fn parse(&self, raw: &str, original: bool) -> Result<J, String> {
        if raw.len() > self.max_bytes.unwrap_or(16384) {
            return Err(label("badLimit"));
        }
        if original
            && self
                .original_utf16
                .is_some_and(|n| raw.encode_utf16().count() > n)
        {
            return Err(label("originalLimit"));
        }
        let v = match self.ty.as_str() {
            "String" => Some(json!(raw)),
            "int" => raw.trim().parse::<i32>().ok().map(J::from),
            "uint" => raw.trim().parse::<u32>().ok().map(J::from),
            _ => parse_complex(&self.ty, raw),
        }
        .filter(|v| fits(&self.ty, v))
        .ok_or_else(|| format!("{} · {}", tr(&self.label), actions::kind(&self.ty)))?;
        if self.min.is_some_and(|n| v.as_f64().is_none_or(|x| x < n))
            || self.max.is_some_and(|n| v.as_f64().is_none_or(|x| x > n))
        {
            return Err(format!("{} · {}", tr(&self.label), label("rangePack")));
        }
        Ok(v)
    }
}
impl Pack {
    pub fn prepare(
        &self,
        a: &Action,
        cat: &[J],
        original: bool,
        tab: bool,
        active: bool,
        read: impl Fn(&str) -> String,
    ) -> Result<Flow, String> {
        if a.disabled {
            return Err(label("disabledPack"));
        }
        if let Some(n) = self.mismatch(a, cat) {
            return Err(format!("{} · {n}", label("incompatible")));
        }
        let spec = |id: &str| {
            self.groups
                .iter()
                .flat_map(|g| &g.fields)
                .find(|f| f.id == id)
                .unwrap()
        };
        for id in &a.required {
            if read(id).trim().is_empty() {
                return Err(format!("{} · {}", label("required"), tr(&spec(id).label)));
            }
        }
        let resolve = |v: &J| -> Result<J, String> {
            let Some(id) = field_ref(v) else {
                return Ok(v.clone());
            };
            let f = spec(id);
            let val = f.parse(&read(id), original)?;
            if let Some(other) = &f.at_most {
                let max = spec(other).parse(&read(other), original)?;
                if !val.as_f64().zip(max.as_f64()).is_some_and(|(x, y)| x <= y) {
                    return Err(label("badProgress"));
                }
            }
            Ok(val)
        };
        let mut calls = VecDeque::new();
        for s in &a.steps {
            if matches!(s.when, Some(Condition::NoTab)) && tab
                || matches!(s.when, Some(Condition::Inactive)) && active
                || s.optional && !self.compatible(s, cat)
            {
                continue;
            }
            let args = s.args.iter().map(resolve).collect::<Result<Vec<_>, _>>()?;
            let expect = s.expect.as_ref().map(resolve).transpose()?;
            if args
                .iter()
                .zip(&self.functions[&s.invoke].params)
                .any(|(v, t)| !fits(t, v))
                || serde_json::to_vec(&(&args, &expect)).unwrap().len() > 22000
            {
                return Err(format!("{} · {}", label("formatError"), s.invoke));
            }
            calls.push_back(Call {
                name: s.invoke.clone(),
                args: J::Array(args),
                expect,
                fill: s.fill.clone(),
                expect_callback: s.expect_callback.clone(),
            });
        }
        Ok(Flow {
            calls,
            callback: a.enter_callback.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{builtin, undefined, Pack, J, LIMIT};
    use serde_json::json;
    fn catalog(p: &Pack) -> Vec<J> {
        p.functions.iter().map(|(name,f)|json!({"name":name,"returns":f.returns,"params":f.params.iter().enumerate().map(|(i,t)|json!({"name":format!("arg{i}"),"type":t})).collect::<Vec<_>>()})).collect()
    }
    #[test]
    fn builtins_roundtrip_and_prepare() {
        for scene in [
            "chat",
            "gems",
            "playerhud",
            "armorhud",
            "shortcuttray",
            "compass",
            "custom",
        ] {
            let p = Pack::parse(&serde_json::to_string(&builtin(scene)).unwrap()).unwrap();
            let mut cat = catalog(&p);
            if scene == "gems" {
                cat.iter_mut().find(|v| v["name"] == "setGemKarma").unwrap()["params"][1]
                    ["default"] = json!(100);
            }
            for g in &p.groups {
                for a in &g.actions {
                    let flow = p
                        .prepare(a, &cat, true, false, false, |id| {
                            if id == "local" {
                                "中文".into()
                            } else {
                                g.fields.iter().find(|v| v.id == id).unwrap().value.clone()
                            }
                        })
                        .unwrap();
                    assert!(!flow.calls.is_empty());
                    if scene == "armorhud" {
                        assert_eq!(
                            flow.calls
                                .iter()
                                .map(|s| s.name.as_str())
                                .collect::<Vec<_>>(),
                            ["setMaxArmor", "setCurrentArmor", "onUpdateUI"]
                        )
                    }
                }
            }
        }
    }
    #[test]
    fn chat_readback_and_utf16() {
        let p = builtin("chat");
        let mut c = catalog(&p);
        let a = &p.groups[0].actions[0];
        let prepare =
            |c: &[J], text: &str| p.prepare(a, c, true, false, false, |_| text.to_owned());
        assert!(prepare(&c, "").is_err());
        assert!(prepare(&c, &"😀".repeat(129)).is_err());
        assert!(prepare(&c, &"😀".repeat(128)).is_ok());
        c.retain(|f| f["name"] != "addTab");
        let flow = prepare(&c, "新").unwrap();
        assert_eq!(flow.calls.len(), 3);
        assert_eq!(flow.calls[2].expect, Some(json!("新")));
        assert_eq!(flow.callback.as_deref(), Some("OnExecute"));
        c.retain(|f| f["name"] != "getInput");
        assert!(prepare(&c, "新").is_err());
    }
    #[test]
    fn check_names_defaults_types_and_ambiguous() {
        let mut p = builtin("gems");
        let d = p.functions.get_mut("setGemKarma").unwrap();
        let mut f = json!({"name":"setGemKarma","params":[{"name":"startMs","type":"int"},{"name":"endMs","type":"int","default":100}],"returns":"void"});
        assert!(d.matches(&f));
        d.names = vec!["now".into(), "maximum".into()];
        assert!(!d.matches(&f));
        d.names.clear();
        f["params"][1].as_object_mut().unwrap().remove("default");
        assert!(d.matches(&f));
        assert!(!super::accepts(f["params"].as_array().unwrap(), 1));
        assert!(super::accepts(f["params"].as_array().unwrap(), 2));
        d.example = None;
        assert!(d.matches(&f));
        f["params"][1]["type"] = json!("String");
        assert!(!d.matches(&f));
        f["params"][1]["type"] = json!("int");
        f["returns"] = json!("int");
        assert!(!d.matches(&f));
        f["returns"] = json!("void");
        f["ambiguous"] = json!(true);
        assert!(!d.matches(&f));
        f["params"] = J::Null;
        assert!(!d.matches(&f));
    }
    #[test]
    fn reject_invalid_pack_and_bad_progress() {
        let p = builtin("gems");
        let mut c = catalog(&p);
        let a = &p.groups[0].actions[0];
        c.iter_mut().find(|v| v["name"] == "setGemKarma").unwrap()["params"][1]["default"] =
            json!(100);
        for v in ["-1", "101", "xyz"] {
            assert!(p
                .prepare(a, &c, false, false, false, |id| if id == "now" {
                    v.into()
                } else {
                    "100".into()
                })
                .is_err())
        }
        let mut raw = serde_json::to_value(&p).unwrap();
        for bad in [json!({"field":"missing"}), json!("wrong"), json!(true)] {
            raw["groups"][0]["actions"][0]["steps"][0]["args"][0] = bad;
            assert!(Pack::parse(&raw.to_string()).is_err());
        }
        assert!(Pack::parse(&" ".repeat(LIMIT + 1)).is_err());
        assert!(Pack::parse(r#"{"version":2,"name":"future","functions":{}}"#).is_err());
    }
    #[test]
    fn null_is_an_assertion_not_an_omitted_key() {
        let p=Pack::parse(r#"{"version":1,"name":"复杂","functions":{"foo":{"params":["Object"],"returns":"*"}},"groups":[{"fields":[],"actions":[{"label":"调用","steps":[{"invoke":"foo","args":[{"x":[null,{"$iggy":"undefined"}]}],"expect":null}]}]}]}"#).unwrap();
        let f = p
            .prepare(
                &p.groups[0].actions[0],
                &catalog(&p),
                false,
                false,
                false,
                |_| unreachable!(),
            )
            .unwrap();
        assert_eq!(f.calls[0].expect, Some(J::Null));
        assert!(undefined(&f.calls[0].args[0]["x"][1]));
    }
    #[test]
    fn callback_must_belong_to_the_same_call() {
        let r = json!({"id":11,"session":3});
        let mut records = std::collections::VecDeque::from([
            json!({"session":3,"parent":11,"dir":"SWF → Rust","name":"Lookup"}),
        ]);
        assert!(super::observed_callback(&records, &r, "Lookup"));
        assert!(!super::observed_callback(&records, &r, "Other"));
        records[0]["parent"] = json!(10);
        assert!(!super::observed_callback(&records, &r, "Lookup"));
        records[0]["parent"] = json!(11);
        records[0]["session"] = json!(2);
        assert!(!super::observed_callback(&records, &r, "Lookup"));
    }
}
