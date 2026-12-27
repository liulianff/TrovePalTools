use std::fs;
use swfdec_abc::model::*;
use trovepal_swf::{Document, Engine, Output};

// Two p.C constructors with distinct bodies and the same unsafe DoABC name.
fn abc(message: &str) -> Vec<u8> {
    let qname = |name, ns| Multiname {
        name,
        ns,
        kind: mn_kind::QNAME,
        ns_set: 0,
        qname: 0,
        params: vec![],
    };
    let body = |method, code| MethodBody {
        method,
        code,
        max_stack: 3,
        local_count: 1,
        init_scope_depth: 0,
        max_scope_depth: 2,
        exceptions: vec![],
        traits: vec![],
    };
    Abc {
        minor: 16,
        major: 46,
        pool: ConstantPool {
            strings: ["p", "C", "Object", message]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            namespaces: vec![
                Namespace {
                    kind: ns_kind::PACKAGE,
                    name: 1,
                },
                Namespace {
                    kind: ns_kind::PACKAGE,
                    name: 0,
                },
            ],
            multinames: vec![qname(2, 1), qname(3, 2)],
            ..Default::default()
        },
        instances: vec![InstanceInfo {
            name: 1,
            super_index: 2,
            flags: 1,
            protected_ns: 0,
            interfaces: vec![],
            iinit: 1,
            traits: vec![],
        }],
        classes: vec![ClassInfo {
            cinit: 2,
            traits: vec![],
        }],
        scripts: vec![ScriptInfo {
            init: 0,
            traits: vec![Trait {
                name: 1,
                kind: trait_kind::CLASS,
                data: TraitData::Class {
                    slot_id: 1,
                    class_info: 0,
                },
                metadata: vec![],
            }],
        }],
        methods: vec![
            MethodInfo {
                params: vec![],
                return_type: 0,
                name: 0,
                flags: 0,
                options: vec![],
                param_names: vec![]
            };
            3
        ],
        bodies: vec![
            body(
                0,
                vec![
                    0xd0, 0x30, 0x65, 0, 0x60, 2, 0x2a, 0x30, 0x58, 0, 0x1d, 0x68, 1, 0x47,
                ],
            ),
            body(1, vec![0xd0, 0x30, 0xd0, 0x49, 0, 0x2c, 4, 0x03]),
            body(2, vec![0xd0, 0x30, 0x47]),
        ],
        ..Default::default()
    }
    .serialize()
}

fn movie_with_first(first: Vec<u8>) -> Vec<u8> {
    let mut swf = vec![70, 87, 83, 10, 0, 0, 0, 0, 8, 0, 0, 24, 1, 0];
    for (code, data) in [
        (82u16, first),
        (
            72,
            Abc {
                minor: 16,
                major: 46,
                ..Default::default()
            }
            .serialize(),
        ),
        (82, abc("second")),
    ] {
        let mut body = if code == 82 {
            b"\0\0\0\0../bad:name\0".to_vec()
        } else {
            vec![]
        };
        body.extend(data);
        swf.extend(((code << 6) | 63).to_le_bytes());
        swf.extend((body.len() as u32).to_le_bytes());
        swf.extend(body);
    }
    swf.extend([64, 0, 0, 0]);
    let len = swf.len() as u32;
    swf[4..8].copy_from_slice(&len.to_le_bytes());
    swf
}

#[test]
fn independent_roots_keep_both_implementations_and_the_empty_tag() {
    let mut doc = Document::open(
        "both.swf".into(),
        movie_with_first(abc("first")),
        Engine::Fd,
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    for engine in [Engine::Fd, Engine::Legacy] {
        doc.index(engine);
        let out = doc.export(dir.path(), Output::ByDoAbc, None).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("doabc.json")).unwrap()).unwrap();
        assert_eq!(
            manifest["duplicatePaths"]["p/C.as"],
            serde_json::json!([0, 2])
        );
        let roots = manifest["roots"].as_array().unwrap();
        assert_eq!(roots.len(), 3);
        assert_eq!(roots[1]["tagCode"], 72);
        assert!(roots[1]["name"].is_null());
        assert!(out.join(roots[1]["sourceRoot"].as_str().unwrap()).is_dir());
        assert_eq!(roots[1]["files"], serde_json::json!([]));
        let merged = doc.export(dir.path(), Output::All, None).unwrap();
        assert!(!merged.join("doabc.json").exists());
        for (ix, tag, message, path) in [(0, 0, "first", "p/C.as"), (1, 2, "second", "p/C_2.as")] {
            let root = &roots[tag];
            assert_eq!(root["tagIndex"], tag);
            assert_eq!(root["name"], "../bad:name");
            assert_eq!(root["files"], serde_json::json!(["p/C.as"]));
            let text = fs::read_to_string(
                out.join(root["sourceRoot"].as_str().unwrap())
                    .join("p/C.as"),
            )
            .unwrap();
            assert!(text.contains("class C") && text.contains(message), "{text}");
            assert_eq!(text, doc.preview(&doc.files[ix]).unwrap().text);
            assert_eq!(text, fs::read_to_string(merged.join(path)).unwrap());
        }
    }
}

#[test]
fn incomplete_index_does_not_publish_a_partial_manifest() {
    let mut doc = Document::open(
        "both.swf".into(),
        movie_with_first(abc("first")),
        Engine::Fd,
    )
    .unwrap();
    doc.files[0].path = "missing.as".into();
    let dir = tempfile::tempdir().unwrap();
    assert!(doc.export(dir.path(), Output::ByDoAbc, None).is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn wildcard_scope_keeps_import_and_metadata_without_fabricating_a_dependency() {
    let mut a = Abc::parse(&abc("first")).unwrap();
    a.pool.strings.extend(
        [
            "example.scope",
            "http://www.adobe.com/2006/flex/mx/internal",
            "field",
            "ResourceBundle",
            "effects",
            "example.external",
        ]
        .map(str::to_owned),
    );
    for (kind, name) in [
        (ns_kind::PACKAGE, 5),
        (ns_kind::NAMESPACE, 6),
        (ns_kind::PACKAGE, 10),
    ] {
        a.pool.namespaces.push(Namespace { kind, name });
    }
    a.pool.ns_sets.push(NsSet {
        ns: vec![2, 3, 4, 5],
    });
    a.pool.multinames.push(Multiname {
        kind: mn_kind::MULTINAME,
        name: 7,
        ns: 0,
        ns_set: 1,
        qname: 0,
        params: vec![],
    });
    // An explicit package reference disqualifies that package from directory recovery.
    a.pool.multinames.push(Multiname {
        kind: mn_kind::QNAME,
        name: 7,
        ns: 5,
        ns_set: 0,
        qname: 0,
        params: vec![],
    });
    a.metadatas.push(MetadataInfo {
        name: 8,
        keys: vec![0],
        values: vec![9],
    });
    a.scripts[0].traits[0].kind |= 0x40;
    a.scripts[0].traits[0].metadata.push(0);
    // super(); throw this.field;
    a.bodies[1].code = vec![0xd0, 0x30, 0xd0, 0x49, 0, 0xd0, 0x66, 3, 0x03];
    let doc = Document::open(
        "scope.swf".into(),
        movie_with_first(a.serialize()),
        Engine::Fd,
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = doc.export(dir.path(), Output::ByDoAbc, None).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("doabc.json")).unwrap()).unwrap();
    let root = &manifest["roots"][0];
    let split = out.join(root["sourceRoot"].as_str().unwrap());
    let merged = doc.export(dir.path(), Output::All, None).unwrap();
    for base in [split, merged] {
        let text = fs::read_to_string(base.join("p/C.as")).unwrap();
        assert!(text.contains("import example.scope.*;"), "{text}");
        assert!(text.contains("import example.external.*;"), "{text}");
        let lines: Vec<_> = text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let i = lines
            .iter()
            .position(|s| s.starts_with("[ResourceBundle"))
            .unwrap();
        assert_eq!(lines[i - 1], "use namespace mx_internal;");
        assert!(lines[i + 1].starts_with("public class C"));
        assert_eq!(fs::read_dir(base.join("example/scope")).unwrap().count(), 0);
        assert!(!base.join("example/external").exists());
    }
    assert_eq!(root["packageDirs"], serde_json::json!(["example/scope"]));
}
