//! Deterministic AS3 filenames, allocated before filtering or decompilation.
use super::*;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

#[derive(Default)]
struct Paths {
    used: HashSet<String>,
    next: HashMap<String, usize>,
}

impl Paths {
    // AS3ScriptExporter.exportActionScript: case-insensitive conflicts get
    // _2, _3, ... even when the host filesystem is case sensitive.
    fn claim(&mut self, path: String) -> String {
        let key = path.to_lowercase();
        if self.used.insert(key.clone()) {
            return path;
        }
        let stem = path.strip_suffix(".as").unwrap_or(&path);
        let n = self.next.entry(key).or_insert(2);
        loop {
            let candidate = format!("{stem}_{n}.as");
            *n += 1;
            if self.used.insert(candidate.to_lowercase()) {
                return candidate;
            }
        }
    }
}

// Treat namespace components as data, including file-private namespace
// URIs, empty package components, drive prefixes and Windows device names.
fn component(raw: &str) -> String {
    let mut name = String::new();
    for ch in raw.chars() {
        if ch.is_control() || r#"<>:"/\|?*"#.contains(ch) {
            write!(name, "_{:04x}", ch as u32).unwrap();
        } else {
            name.push(ch);
        }
    }
    let stem = name.split('.').next().unwrap().trim().to_uppercase();
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.chars().count() == 4
            && stem.ends_with(char::is_numeric)
    {
        name.insert(0, '_');
        if name.ends_with([' ', '.']) {
            name.push('_');
        }
    }
    name
}

pub(super) fn source_path(pkg: &str, name: &str) -> String {
    let file = format!("{}.as", component(name));
    if pkg.is_empty() {
        file
    } else {
        let dirs: Vec<_> = pkg.split('.').map(component).collect();
        format!("{}/{file}", dirs.join("/"))
    }
}

#[derive(Default)]
pub(super) struct Layout {
    pub classes: HashMap<usize, String>,
    pub scripts: HashMap<usize, String>,
    pub diagnostics: String,
}

impl Layout {
    pub fn new(abc: &Abc, engine: As3Engine) -> Self {
        let mut paths = Paths::default();
        let mut layout = Self::default();
        let mut add = |index, raw: String, class| {
            let assigned = paths.claim(raw.clone());
            if raw != assigned {
                let kind = if class { "class" } else { "script" };
                writeln!(
                    layout.diagnostics,
                    "PATH {kind}={index} {raw:?} -> {assigned:?}"
                )
                .unwrap();
            }
            if class {
                layout.classes.insert(index, assigned);
            } else {
                layout.scripts.insert(index, assigned);
            }
        };
        if engine == As3Engine::Legacy {
            for ix in 0..abc.instances.len() {
                add(ix, class_source_path(abc, ix), true);
            }
        }
        for (i, script) in abc.scripts.iter().enumerate() {
            if engine == As3Engine::Fd {
                let classes = script_class_indices(abc, script);
                let first = primary_script_class(abc, &classes);
                for ix in classes {
                    if Some(ix) == first || public_script_class(abc, ix) {
                        add(ix, class_source_path(abc, ix), true);
                    }
                }
            }
            if engine == As3Engine::Fd {
                if fd_class::private_script_block(abc, i).is_some() { continue; }
                if let Some(binding) = script_private_binding(abc, script) {
                    if binding.owner.is_none() {
                        let (pkg, name) = qname_parts(abc, script.traits[0].name);
                        add(i, source_path(&pkg, &name), false);
                    }
                    continue;
                }
            }
            if let Some(path) = script_source_path(abc, script) {
                add(i, path, false);
            }
        }
        layout
    }

    pub fn paths(self) -> Vec<String> {
        let mut paths: Vec<_> = self
            .classes
            .into_values()
            .chain(self.scripts.into_values())
            .collect();
        paths.sort();
        paths
    }
}

/// Per-ABC selection uses the same names as source_paths(). Resolve collisions
/// across DoABC tags in movie order, including names omitted by the filter.
pub(super) fn resolve_movie_paths(
    export: &mut As3ClassExport,
    abc: &Abc,
    engine: As3Engine,
    all: &[&Abc],
) {
    if all.len() < 2 {
        return;
    }
    let Some(index) = all.iter().position(|&a| std::ptr::eq(a, abc)) else {
        return;
    };
    if index == 0 {
        return;
    }
    let mut paths = Paths::default();
    let mut remap = HashMap::new();
    for (i, &other) in all[..=index].iter().enumerate() {
        for local in source_paths(other, engine) {
            let dest = paths.claim(local.clone());
            if i == index && dest != local {
                remap.insert(local, dest);
            }
        }
    }
    for (name, _) in &mut export.files {
        if let Some(dest) = remap.remove(name) {
            writeln!(export.diagnostics, "PATH abc={index} {name:?} -> {dest:?}").unwrap();
            *name = dest;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn private_function_fixture() -> Abc {
        use swfdec_abc::model::*;
        let method = |ret| MethodInfo {
            params: vec![], return_type: ret, name: 0, flags: 0,
            options: vec![], param_names: vec![],
        };
        let body = |method, code| MethodBody {
            method, code, max_stack: 3, local_count: 1, init_scope_depth: 0,
            max_scope_depth: 2, exceptions: vec![], traits: vec![],
        };
        let qname = |name, ns| Multiname {
            name, ns, kind: mn_kind::QNAME, ns_set: 0, qname: 0, params: vec![],
        };
        let trait_ = |name, kind, data| Trait { name, kind, data, metadata: vec![] };
        Abc {
            pool: ConstantPool {
                strings: ["p", "C", "Object", "FilePrivateNS:C", "hidden", "void"]
                    .into_iter().map(str::to_owned).collect(),
                namespaces: vec![
                    Namespace { kind: ns_kind::PACKAGE, name: 1 },
                    Namespace { kind: ns_kind::PACKAGE, name: 0 },
                    Namespace { kind: ns_kind::PRIVATE, name: 4 },
                ],
                multinames: vec![qname(2, 1), qname(3, 2), qname(5, 3), qname(6, 2)],
                ..Default::default()
            },
            instances: vec![InstanceInfo { name: 1, super_index: 2, flags: 1,
                protected_ns: 0, interfaces: vec![], iinit: 1, traits: vec![] }],
            classes: vec![ClassInfo { cinit: 2, traits: vec![] }],
            scripts: vec![ScriptInfo { init: 0, traits: vec![
                trait_(1, trait_kind::CLASS, TraitData::Class { slot_id: 1, class_info: 0 }),
                trait_(3, trait_kind::SLOT, TraitData::Slot { slot_id: 2, type_index: 0,
                    value_index: 0, value_kind: 0 }),
            ] }],
            methods: vec![method(0), method(0), method(0), method(4)],
            bodies: vec![
                body(0, vec![0xd0, 0x30, 0x65, 0, 0x60, 2, 0x2a, 0x30, 0x58, 0,
                    0x1d, 0x68, 1, 0x64, 0x40, 3, 0x61, 3, 0x47]),
                body(1, vec![0xd0, 0x30, 0xd0, 0x49, 0, 0x60, 3, 0x64, 0x41, 0, 0x47]),
                body(2, vec![0xd0, 0x30, 0x47]),
                body(3, vec![0xd0, 0x30, 0x47]),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn file_private_function_stays_with_owned_class() {
        let abc = private_function_fixture();
        assert!(file_private_function(&abc, &abc.scripts[0]).is_some());
        assert_eq!(source_paths(&abc, As3Engine::Fd), ["p/C.as"]);
        let export = fd_class::render_abc_fd(&abc, &PlayerTraits::new());
        assert_eq!(export.files.len(), 1);
        let (_, source) = &export.files[0];
        assert!(source.contains("hidden();"), "{source}");
        assert!(source.contains("function hidden():void"), "{source}");
        assert!(!source.contains("FilePrivateNS:"));
        assert!(export.diagnostics.is_empty(), "{}", export.diagnostics);
        let render = |path: &str| fd_class::render_abc_fd_filtered(&abc, &PlayerTraits::new(),
            &Default::default(), &Default::default(), None, &Default::default(),
            Some(&|out| out == path));
        assert_eq!(render("p/C.as").files, export.files);
        assert!(render("FilePrivateNS_003aC/hidden.as").files.is_empty());
    }

    #[test]
    fn interface_keeps_parent_package_for_single_namespace_multiname() {
        use swfdec_abc::model::*;
        let mut abc = private_function_fixture();
        abc.scripts[0].traits.truncate(1);
        abc.instances[0].flags = 5;
        abc.instances[0].super_index = 0;
        abc.instances[0].interfaces = vec![5];
        abc.pool.strings.push("other".into());
        abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name: 7 });
        abc.pool.ns_sets.push(NsSet { ns: vec![4] });
        abc.pool.multinames.push(Multiname {
            name: 2, ns: 0, kind: mn_kind::MULTINAME, ns_set: 1, qname: 0, params: vec![],
        });
        let export = fd_class::render_abc_fd(&abc, &PlayerTraits::new());
        assert!(export.files[0].1.contains("interface C extends other.C"), "{}", export.files[0].1);
    }

    #[test]
    fn private_members_with_distinct_qnames_keep_distinct_references() {
        use swfdec_abc::model::*;
        let mut abc = private_function_fixture();
        abc.scripts[0].traits.truncate(1);
        abc.pool.namespaces.push(Namespace { kind: ns_kind::PRIVATE, name: 4 });
        abc.pool.multinames.push(Multiname {
            name: 5, ns: 4, kind: mn_kind::QNAME, ns_set: 0, qname: 0, params: vec![],
        });
        for name in [3, 5] {
            abc.instances[0].traits.push(Trait {
                name, kind: trait_kind::METHOD, metadata: vec![],
                data: TraitData::Method { disp_id: 0, method_info: 3 },
            });
        }
        abc.bodies[1].code = vec![0xd0, 0x30, 0xd0, 0x49, 0, 0xd0, 0x4f, 3, 0,
            0xd0, 0x4f, 5, 0, 0x47];
        let export = fd_class::render_abc_fd(&abc, &PlayerTraits::new());
        let source = &export.files[0].1;
        for ns in [3, 4] {
            assert!(source.contains(&format!("private function hidden_private_{ns}()")), "{source}");
            assert!(source.contains(&format!("this.hidden_private_{ns}()")), "{source}");
        }
        assert_eq!(abc.pool.string(5), Some("hidden"));
        assert_eq!(abc.pool.multiname(3).unwrap().name, abc.pool.multiname(5).unwrap().name);
    }

    #[test]
    fn private_script_keeps_assignments_and_const_in_order() {
        use swfdec_abc::model::*;
        let mut abc = private_function_fixture();
        abc.pool.strings.extend(["int".into(), "limit".into()]);
        for (name, ns) in [(7, 2), (8, 3)] {
            abc.pool.multinames.push(Multiname {
                name, ns, kind: mn_kind::QNAME, ns_set: 0, qname: 0, params: vec![],
            });
        }
        let traits = &mut abc.scripts[0].traits;
        traits[1].data = TraitData::Slot { slot_id: 2, type_index: 5, value_index: 0, value_kind: 0 };
        traits.push(Trait { name: 6, kind: trait_kind::CONST, metadata: vec![],
            data: TraitData::Slot { slot_id: 3, type_index: 5, value_index: 0, value_kind: 0 } });
        abc.bodies[0].code.splice(13.., [0x5e, 3, 0x24, 5, 0x61, 3, 0x5e, 6, 0x24, 8, 0x68, 6, 0x47]);
        abc.bodies[1].code = vec![0xd0, 0x30, 0xd0, 0x49, 0, 0x47];
        let block = fd_class::private_script_block(&abc, 0).unwrap();
        assert!(block.find("hidden = 5;").unwrap() < block.find("const limit:int = 8;").unwrap());
        abc.pool.namespaces[2].kind = ns_kind::PACKAGE;
        assert!(fd_class::private_script_block(&abc, 0).is_none());
    }

    #[test]
    fn private_integer_initializer_follows_the_class_in_both_compilers() {
        use swfdec_abc::model::*;
        for (namespace, code) in [
            ("FilePrivateNS:C", vec![0x24, 5, 0x5e, 3, 0x2b, 0x61, 3, 0x47]),
            ("C.as$12", vec![0x5d, 3, 0x24, 5, 0x61, 3, 0x47]),
        ] {
            let mut abc = private_function_fixture();
            abc.pool.strings[3] = namespace.into();
            abc.pool.strings[5] = "int".into();
            abc.scripts[0].traits[1].data = TraitData::Slot {
                slot_id: 2, type_index: 4, value_index: 0, value_kind: 0,
            };
            abc.bodies[0].code.splice(13.., code);
            abc.bodies[1].code = vec![0xd0, 0x30, 0xd0, 0x49, 0, 0x47];
            let export = fd_class::render_abc_fd(&abc, &PlayerTraits::new());
            assert_eq!(source_paths(&abc, As3Engine::Fd), ["p/C.as"]);
            assert_eq!(export.files.len(), 1);
            assert!(export.files[0].1.contains("var hidden:int = 5;"));
            abc.bodies[0].code.splice(13..13, [0x20, 0x29]);
            assert_eq!(source_paths(&abc, As3Engine::Fd).len(), 2);
        }
    }

    #[test]
    fn package_function_owns_a_private_function_without_changing_its_path() {
        use swfdec_abc::model::*;
        let mut abc = private_function_fixture();
        abc.pool.strings[3] = "C.as$42".into();
        abc.pool.strings.push("Function".into());
        let mut ty = abc.pool.multinames[3].clone();
        ty.name = 7;
        abc.pool.multinames.push(ty);
        let traits = &mut abc.scripts[0].traits;
        traits[0].kind = trait_kind::METHOD;
        traits[0].data = TraitData::Method { disp_id: 1, method_info: 1 };
        traits[1].kind = trait_kind::CONST;
        traits[1].data = TraitData::Slot { slot_id: 1, type_index: 5, value_index: 0, value_kind: 0 };
        abc.bodies[0].code = vec![0xd0, 0x30, 0x5d, 3, 0x40, 3, 0x68, 3, 0x47];
        abc.bodies[1].code = vec![0xd0, 0x30, 0x47];
        let export = fd_class::render_abc_fd(&abc, &PlayerTraits::new());
        assert_eq!(source_paths(&abc, As3Engine::Fd), ["p/C.as"]);
        assert_eq!(export.files[0].0, "p/C.as");
        assert!(export.files[0].1.contains("function hidden():void"));
        abc.pool.strings[3] = "Other.as$42".into();
        assert!(script_private_binding(&abc, &abc.scripts[0]).is_none());
    }

    #[test]
    fn file_private_function_rejects_ambiguous_bindings() {
        use swfdec_abc::model::{mn_kind, ns_kind, Multiname, NsSet, Trait, TraitData};
        let rejects = |abc: Abc| {
            assert!(file_private_function(&abc, &abc.scripts[0]).is_none());
            assert_eq!(source_paths(&abc, As3Engine::Fd).len(), 2);
        };
        let fixture = private_function_fixture();
        let mut public = fixture.clone();
        public.pool.namespaces[2].kind = ns_kind::PACKAGE;
        rejects(public);
        let mut capture = fixture.clone();
        capture.bodies[3].code.splice(2..2, [0x67, 0, 0x29]);
        rejects(capture);
        let mut reassigned = fixture.clone();
        reassigned.bodies[0].code.splice(18..18, [0x64, 0x20, 0x61, 3]);
        rejects(reassigned);
        let mut other_context = fixture.clone();
        let mut foreign = fixture.bodies[1].clone();
        foreign.method = 4;
        other_context.bodies.push(foreign);
        rejects(other_context);
        let mut ambiguous = fixture.clone();
        ambiguous.pool.ns_sets.push(NsSet { ns: vec![3, 1] });
        ambiguous.pool.multinames.push(Multiname { kind: mn_kind::MULTINAME, name: 5,
            ns: 0, ns_set: 1, qname: 0, params: vec![] });
        rejects(ambiguous);
        let mut local = fixture.clone();
        local.bodies[1].local_count = 2;
        rejects(local);
        let mut param = fixture.clone();
        param.methods[1].params.push(4);
        rejects(param);
        let mut shadow = fixture;
        shadow.instances[0].traits.push(Trait { name: 3, kind: trait_kind::METHOD,
            data: TraitData::Method { disp_id: 0, method_info: 3 }, metadata: vec![] });
        rejects(shadow);
    }

    #[test]
    fn conflicts_reserve_generated_names_and_keep_case() {
        let mut paths = Paths::default();
        for (input, expected) in [
            ("p/Foo.as", "p/Foo.as"),
            ("p/foo_2.as", "p/foo_2.as"),
            ("P/foo.as", "P/foo_3.as"),
            ("p/Foo.as", "p/Foo_4.as"),
        ] {
            assert_eq!(paths.claim(input.into()), expected);
        }
    }
    #[test]
    fn package_components_cannot_escape_the_destination() {
        assert_eq!(source_path("com.example", "Thing"), "com/example/Thing.as");
        assert_eq!(
            source_path("FilePrivateNS:X", "aux"),
            "FilePrivateNS_003aX/_aux.as"
        );
        let path = source_path("..", "../foo\\src");
        assert!(!path.split('/').any(|s| matches!(s, "" | "." | "..")));
        assert!(!path.contains('\\'));
    }
}
