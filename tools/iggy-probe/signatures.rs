//! Static analysis only. Recover callback names and statically typed receivers.
#[path = "callback_flow.rs"]
mod flow;
use serde_json::{json, Value as Json};
use swfdec_abc::{
    disasm::{decode_operand_values, opcode_def},
    model::{OptionValue, TraitData},
    Abc, ConstantPool,
};
use swfdec_core::{swf::Swf, tags::code};

fn default(pool: &ConstantPool, v: &OptionValue) -> Json {
    match v.kind {
        1 => json!(pool.string(v.value).unwrap_or("")),
        3 => json!(pool.int(v.value).unwrap_or(0)),
        4 => json!(pool.uint(v.value).unwrap_or(0)),
        6 => json!(pool.double(v.value).unwrap_or(0.)),
        10 => json!(false),
        11 => json!(true),
        12 => Json::Null,
        _ => json!({"$iggy":"undefined"}),
    }
}
// Duplicate constant-pool entries may denote the same public QName.
// Private namespaces, however, are identities even when their text matches.
fn same_name(pool: &ConstantPool, a: u32, b: u32) -> bool {
    if a == 0 || b == 0 {
        return false;
    }
    if a == b {
        return true;
    }
    let (Some(a), Some(b)) = (pool.multiname(a), pool.multiname(b)) else {
        return false;
    };
    if a.kind != 7 || b.kind != 7 || pool.string(a.name) != pool.string(b.name) {
        return false;
    }
    if a.ns == b.ns {
        return true;
    }
    let (Some(x), Some(y)) = (pool.namespace(a.ns), pool.namespace(b.ns)) else {
        return false;
    };
    x.kind == 0x16 && y.kind == 0x16 && pool.string(x.name) == pool.string(y.name)
}

fn class_index(abc: &Abc, name: u32) -> Option<usize> {
    let mut matches = abc
        .instances
        .iter()
        .enumerate()
        .filter(|(_, c)| same_name(&abc.pool, c.name, name));
    let index = matches.next()?.0;
    matches.next().is_none().then_some(index)
}

fn member(abc: &Abc, mut owner: usize, name: u32) -> Option<(usize, &swfdec_abc::Trait)> {
    // Bound the walk even for a malformed cyclic superclass chain.
    for _ in 0..abc.instances.len().min(64) {
        let class = abc.instances.get(owner)?;
        let mut candidates = class
            .traits
            .iter()
            .filter(|t| same_name(&abc.pool, t.name, name));
        if let Some(t) = candidates.next() {
            return candidates.next().is_none().then_some((owner, t));
        }
        owner = class_index(abc, class.super_index)?;
    }
    None
}

// Only follow this.field...method when every step is an unambiguous typed
// slot in this ABC. A getter, local alias or dynamic property is not proof.
fn receiver_method(abc: &Abc, mut owner: usize, path: &[(u8, &str, u32)]) -> Option<(usize, u32)> {
    let [(0xd0, _, _), rest @ ..] = path else {
        return None;
    };
    let (last, fields) = rest.split_last()?;
    for &(op, _, name) in fields {
        if op != 0x66 {
            return None;
        }
        let (_, t) = member(abc, owner, name)?;
        let TraitData::Slot { type_index, .. } = t.data else {
            return None;
        };
        owner = class_index(abc, type_index)?;
    }
    if last.0 != 0x66 {
        return None;
    }
    let (owner, t) = member(abc, owner, last.2)?;
    match t.data {
        TraitData::Method { method_info, .. } if t.kind & 15 == 1 => Some((owner, method_info)),
        _ => None,
    }
}

pub fn scan(bytes: &[u8]) -> Vec<Json> {
    let Ok(movie) = Swf::parse_owned(bytes.to_vec()) else {
        return vec![];
    };
    let mut found = vec![];
    for (tag, t) in movie.timeline.tags.iter().enumerate() {
        let data = match t.code {
            code::DO_ABC => &t.body[..],
            code::DO_ABC2 => {
                let Some(b) = t.body.get(4..) else {
                    continue;
                };
                let Some(end) = b.iter().position(|&v| v == 0) else {
                    continue;
                };
                &b[end + 1..]
            }
            _ => continue,
        };
        let Ok(abc) = Abc::parse(data) else {
            continue;
        };
        let pool = &abc.pool;
        let name = |i| {
            pool.multiname(i)
                .and_then(|m| pool.string(m.name))
                .unwrap_or("*")
        };
        // Skip bodies without a callproperty/callpropvoid targeting addCallback.
        let names: Vec<_> = (1..=pool.multinames.len() as u32)
            .filter(|&i| name(i) == "addCallback")
            .collect();
        for body in &abc.bodies {
            if names.is_empty()
                || !body.code.iter().enumerate().any(|(pos, op)| {
                    matches!(op, 0x46 | 0x4f)
                        && decode_operand_values(
                            &body.code,
                            pos + 1,
                            opcode_def(*op).unwrap().operands,
                        )
                        .is_ok_and(|(v, _)| names.contains(&(v[0] as u32)))
                })
            {
                continue;
            }
            for (offset, public, path) in flow::registrations(pool, &body.code, &body.exceptions) {
                let path = path.as_slice();
                let target = path.last().map(|x| x.1).unwrap_or("");
                let method = |t: &swfdec_abc::Trait| {
                    if let TraitData::Method { method_info, .. } = t.data {
                        Some(method_info)
                    } else {
                        None
                    }
                };
                for (i, class) in abc.instances.iter().enumerate() {
                    let traits = || class.traits.iter().chain(&abc.classes[i].traits);
                    if class.iinit != body.method
                        && abc.classes[i].cinit != body.method
                        && !traits().any(|t| method(t) == Some(body.method))
                    {
                        continue;
                    }

                    let binding = match path {
                        [(0x40, _, index)] => Some((i, *index)),
                        [(0x5d, _, first), (0x66, _, q)] if !same_name(pool, *first, *q) => None,
                        [(0x60, _, q)] | [(0x5d, _, _), (0x66, _, q)] => {
                            let mut found = traits()
                                .filter(|t| same_name(pool, t.name, *q) && t.kind & 15 == 1);
                            found
                                .next()
                                .and_then(method)
                                .filter(|_| found.next().is_none())
                                .map(|m| (i, m))
                        }
                        _ => receiver_method(&abc, i, path),
                    };
                    let mut result = json!({"name":public,"class":name(class.name),"method":target,"tag":tag,"body":body.method,"offset":offset,"params":null,"returns":"?"});
                    if let Some((owner, m)) = binding
                        .and_then(|(owner, id)| abc.methods.get(id as usize).map(|m| (owner, m)))
                    {
                        if owner != i {
                            result["registeredBy"] = json!(name(class.name));
                            result["class"] = json!(name(abc.instances[owner].name));
                        }
                        if matches!(path, [(0x40, _, _)]) {
                            result["method"] = json!("<closure>");
                        }
                        let required = m.params.len().saturating_sub(m.options.len());
                        let params: Vec<_> = m
                            .params
                            .iter()
                            .enumerate()
                            .map(|(j, &ty)| {
                                let label = m
                                    .param_names
                                    .get(j)
                                    .and_then(|&n| pool.string(n))
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| format!("arg{j}"));
                                let mut arg = json!({"name":label,"type":name(ty)});
                                if j >= required {
                                    arg["default"] = default(pool, &m.options[j - required]);
                                }
                                arg
                            })
                            .collect();
                        result["params"] = json!(params);
                        result["returns"] = json!(name(m.return_type));
                    }
                    found.push(result);
                    break;
                }
            }
        }
    }
    found.sort_by_key(|v| v["name"].as_str().unwrap().to_owned());
    // A static scan cannot decide which registration wins at run time.
    found.dedup_by(|next, first| {
        if next["name"] != first["name"] {
            return false;
        }
        first["params"] = Json::Null;
        first["returns"] = json!("?");
        first["ambiguous"] = json!(true);
        true
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use swfdec_abc::model::{InstanceInfo, Multiname, Namespace, Trait};

    #[test]
    #[ignore = "set IGGY_CALLBACK_FIXTURE to CallbackFixture.as compiled without optimization"]
    fn compiled_callback_fixture() {
        let data = std::fs::read(std::env::var("IGGY_CALLBACK_FIXTURE").unwrap()).unwrap();
        let catalog = scan(&data);
        println!("{catalog:#?}");
        assert_eq!(catalog.len(), 4);
        let lookup = |name: &str| catalog.iter().find(|f| f["name"] == name).unwrap();
        assert_eq!(lookup("addStat")["params"][0]["name"], "host");
        assert_eq!(lookup("addStat")["returns"], "void");
        let f = lookup("setGemKarma");
        assert_eq!(f["method"], "interval");
        assert_eq!(f["params"][0]["type"], "int");
        assert_eq!(f["params"][1]["default"], 100);
        assert_eq!(lookup("slot7")["params"][0]["type"], "String");
        assert_eq!(lookup("repeat")["ambiguous"], true);
        assert!(lookup("repeat")["params"].is_null());
    }

    #[test]
    fn typed_slot_follows_inheritance_but_rejects_ambiguous_and_private_targets() {
        let mut abc = Abc::default();
        abc.pool.strings = ["Host", "field", "Controller", "Base", "run"]
            .map(String::from)
            .to_vec();
        abc.pool.namespaces = vec![
            Namespace {
                kind: 0x16,
                name: 0
            };
            2
        ];
        abc.pool.multinames = (1..=6)
            .map(|i| Multiname {
                kind: 7,
                name: if i == 6 { 3 } else { i },
                ns: if i == 6 { 2 } else { 1 },
                ns_set: 0,
                qname: 0,
                params: vec![],
            })
            .collect();
        let class = |name, super_index, traits| InstanceInfo {
            name,
            super_index,
            flags: 0,
            protected_ns: 0,
            interfaces: vec![],
            iinit: 0,
            traits,
        };
        let slot = Trait {
            kind: 0,
            name: 2,
            data: TraitData::Slot {
                slot_id: 1,
                type_index: 6,
                value_index: 0,
                value_kind: 0,
            },
            metadata: vec![],
        };
        let method = Trait {
            kind: 1,
            name: 5,
            data: TraitData::Method {
                disp_id: 1,
                method_info: 42,
            },
            metadata: vec![],
        };
        abc.instances = vec![
            class(1, 0, vec![slot]),
            class(3, 4, vec![]),
            class(4, 0, vec![method]),
        ];
        let path = [(0xd0, "", 0), (0x66, "field", 2), (0x66, "run", 5)];
        assert_eq!(receiver_method(&abc, 0, &path), Some((2, 42)));
        abc.instances.push(class(3, 4, vec![]));
        assert_eq!(receiver_method(&abc, 0, &path), None);
        abc.instances.pop();
        for ns in &mut abc.pool.namespaces {
            ns.kind = 5;
        }
        assert_eq!(receiver_method(&abc, 0, &path), None);
    }
}
