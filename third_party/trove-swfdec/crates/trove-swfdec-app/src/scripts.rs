//! Extracts class/method structure from a parsed ABC so the tree can show
//! FFDec-style script entries (`<default package>` → `Chat` → methods).

use std::collections::HashMap;

use swfdec_abc::model::{mn_kind, trait_kind, Abc, TraitData};

/// One method of a class (or the class constructor).
#[derive(Clone)]
pub struct ScriptMethod {
    pub name: String,
    /// Index into `Abc.bodies`.
    pub body_ix: usize,
}

/// A class declared in the ABC (from `instance_info`).
#[derive(Clone)]
pub struct ScriptClass {
    pub index: usize,
    /// Package part of the QName ("" for the default package).
    pub package: String,
    /// Bare class name.
    pub name: String,
    /// Body index of the instance constructor, when a body exists.
    pub ctor_body: Option<usize>,
    pub methods: Vec<ScriptMethod>,
}

/// (package, bare name) for a multiname; falls back to `#index`.
fn qname_parts(abc: &Abc, mn_index: u32) -> (String, String) {
    let Some(mn) = abc.pool.multiname(mn_index) else {
        return (String::new(), format!("#{mn_index}"));
    };
    let name = abc.pool.string(mn.name).unwrap_or("").to_string();
    let pkg = if mn.kind == mn_kind::QNAME {
        abc.pool
            .namespace(mn.ns)
            .and_then(|ns| abc.pool.string(ns.name))
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    (pkg, name)
}

fn trait_method_name(abc: &Abc, t: &swfdec_abc::Trait) -> String {
    qname_parts(abc, t.name).1
}

/// Extracts classes in declaration order. Anonymous classes (no usable
/// QName) are skipped; their bodies still appear through `body_labels`.
pub fn extract_classes(abc: &Abc) -> Vec<ScriptClass> {
    let body_of_method: HashMap<u32, usize> = abc
        .bodies
        .iter()
        .enumerate()
        .map(|(ix, b)| (b.method, ix))
        .collect();

    let mut out = Vec::new();
    for (index, inst) in abc.instances.iter().enumerate() {
        let (pkg, name) = qname_parts(abc, inst.name);
        if name.is_empty() {
            continue;
        }
        let mut class = ScriptClass {
            index,
            package: pkg,
            name,
            ctor_body: body_of_method.get(&inst.iinit).copied(),
            methods: Vec::new(),
        };
        for t in &inst.traits {
            let base = t.kind & 0x07;
            if base != trait_kind::METHOD && base != trait_kind::GETTER && base != trait_kind::SETTER
            {
                continue;
            }
            let TraitData::Method { method_info, .. } = &t.data else {
                continue;
            };
            let Some(&body_ix) = body_of_method.get(method_info) else {
                continue;
            };
            let mut mname = trait_method_name(abc, t);
            if base == trait_kind::GETTER {
                mname = format!("get {mname}");
            } else if base == trait_kind::SETTER {
                mname = format!("set {mname}");
            }
            if mname.is_empty() {
                mname = format!("method#{method_info}");
            }
            class.methods.push(ScriptMethod {
                name: mname,
                body_ix,
            });
        }
        out.push(class);
    }
    out
}

/// Body-index → display label ("Class()", "Class.method") for the p-code
/// header; anonymous bodies get no entry.
pub fn body_labels(abc: &Abc, classes: &[ScriptClass]) -> HashMap<usize, String> {
    let mut out = HashMap::new();
    for c in classes {
        let prefix = if c.package.is_empty() {
            c.name.clone()
        } else {
            format!("{}.{}", c.package, c.name)
        };
        if let Some(ix) = c.ctor_body {
            out.entry(ix).or_insert_with(|| format!("{prefix}()"));
        }
        for m in &c.methods {
            out.entry(m.body_ix)
                .or_insert_with(|| format!("{prefix}.{}", m.name));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use swfdec_abc::model::{InstanceInfo, Multiname, Namespace, Trait, TraitData};

    fn test_abc() -> Abc {
        let mut abc = Abc::default();
        abc.pool.strings = vec!["chat".into(), "Chat".into(), "onClick".into()];
        abc.pool.namespaces = vec![Namespace { kind: 22, name: 1 }];
        abc.pool.multinames = vec![
            Multiname { kind: 7, name: 2, ns: 1, ns_set: 0, qname: 0, params: vec![] }, // chat.Chat
            Multiname { kind: 7, name: 3, ns: 1, ns_set: 0, qname: 0, params: vec![] }, // chat.onClick
        ];
        abc.instances = vec![InstanceInfo {
            name: 1,
            super_index: 0,
            flags: 0,
            protected_ns: 0,
            interfaces: vec![],
            iinit: 0,
            traits: vec![Trait {
                kind: trait_kind::METHOD,
                name: 2,
                data: TraitData::Method { disp_id: 0, method_info: 1 },
                metadata: vec![],
            }],
        }];
        abc.bodies = vec![
            swfdec_abc::MethodBody {
                method: 0,
                max_stack: 0,
                local_count: 1,
                init_scope_depth: 0,
                max_scope_depth: 0,
                code: vec![0xd0, 0x30, 0x47],
                exceptions: vec![],
                traits: vec![],
            },
            swfdec_abc::MethodBody {
                method: 1,
                max_stack: 0,
                local_count: 1,
                init_scope_depth: 0,
                max_scope_depth: 0,
                code: vec![0x47],
                exceptions: vec![],
                traits: vec![],
            },
        ];
        abc
    }

    #[test]
    fn extracts_class_and_methods() {
        let abc = test_abc();
        let classes = extract_classes(&abc);
        assert_eq!(classes.len(), 1);
        let c = &classes[0];
        assert_eq!(c.package, "chat");
        assert_eq!(c.name, "Chat");
        assert_eq!(c.ctor_body, Some(0));
        assert_eq!(c.methods.len(), 1);
        assert_eq!(c.methods[0].name, "onClick");
        assert_eq!(c.methods[0].body_ix, 1);

        let labels = body_labels(&abc, &classes);
        assert_eq!(labels.get(&0).unwrap(), "chat.Chat()");
        assert_eq!(labels.get(&1).unwrap(), "chat.Chat.onClick");
    }
}
