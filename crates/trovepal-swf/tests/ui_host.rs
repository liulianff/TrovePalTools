//! AIR-only copies of trusted game fixtures. Never used to create user output.
//! Supply SWF_FIXTURES, SWF_ANIMATE, SWF_AIR_SDK, SWF_SHARED_SWC and an
//! empty SWF_OUT. Checks the production edit before adapting either input.
use std::{env, fs, path::PathBuf, process::Command};
use swfdec_abc::{read::AbcReader, Abc};
use swfdec_core::swf::Swf;
use trovepal_swf::{Document, Engine, Output};
fn host_copy(input: &[u8], bindings: &serde_json::Value) -> Vec<u8> {
    let mut movie = Swf::parse(input).unwrap();
    let mut names = Vec::new();
    for t in &movie.timeline.tags {
        if t.code == 76 {
            let mut rest = &t.body[2..];
            while !rest.is_empty() {
                let end = 2 + rest[2..].iter().position(|b| *b == 0).unwrap();
                names.push(String::from_utf8_lossy(&rest[2..end]).to_string());
                rest = &rest[end + 1..];
            }
        }
    }
    for t in &mut movie.timeline.tags {
        if t.code != 82 {
            continue;
        }
        let mut body = t.body.clone();
        let off = 5 + body[4..].iter().position(|b| *b == 0).unwrap();
        let raw = &mut body[off..];
        let mut a = Abc::parse(raw).unwrap();
        // AIR rejects timeline names absent from sealed AS3 declarations.
        for c in &mut a.instances {
            let m = a.pool.multiname(c.name).unwrap();
            let ns = a.pool.namespace(m.ns).unwrap();
            let n = format!(
                "{}.{}",
                a.pool.string(ns.name).unwrap(),
                a.pool.string(m.name).unwrap()
            );
            if names.iter().any(|v| v == n.trim_start_matches('.')) {
                c.flags &= !1;
            }
        }
        for ns in &mut a.pool.namespaces {
            if ns.kind == 22
                && a.pool
                    .strings
                    .get(ns.name.wrapping_sub(1) as usize)
                    .is_some_and(|s| s == "flash.external")
            {
                a.pool.strings.push("probe.external".into());
                ns.name = a.pool.strings.len() as u32;
            }
        }
        let mut qname = a
            .pool
            .multinames
            .iter()
            .find(|m| m.kind == 7)
            .unwrap()
            .clone();
        a.pool.strings.push("probe.external".into());
        a.pool.namespaces.push(swfdec_abc::model::Namespace {
            kind: 22,
            name: a.pool.strings.len() as u32,
        });
        qname.ns = a.pool.namespaces.len() as u32;
        a.pool.strings.push("hostStage".into());
        qname.name = a.pool.strings.len() as u32;
        a.pool.multinames.push(qname);
        let mut ins = vec![0x60];
        swfdec_abc::read::write_u32_buf(&mut ins, a.pool.multinames.len() as u32);
        a.pool.strings.push(String::new());
        for c in &mut a.instances {
            let name = a
                .pool
                .string(a.pool.multiname(c.name).unwrap().name)
                .unwrap();
            for tr in &mut c.traits {
                let prop = a
                    .pool
                    .string(a.pool.multiname(tr.name).unwrap().name)
                    .unwrap();
                if let swfdec_abc::model::TraitData::Slot {
                    value_kind,
                    value_index,
                    ..
                } = &mut tr.data
                {
                    if name == "TabHeader" && prop == "_label" && *value_index == 0 {
                        *value_kind = 1;
                        *value_index = a.pool.strings.len() as u32;
                    }
                }
            }
        }
        // Support stage reads before ADDED_TO_STAGE. Pad to the exact instruction
        // width so the original branch targets and exception addresses stay valid.
        for j in 0..a.bodies.len() {
            let lines = swfdec_abc::disassemble(&a, &a.bodies[j].code).unwrap();
            for w in lines.windows(3) {
                let x = w[1].offset;
                let mut left = x;
                let end = w[2].offset;
                let code = &mut a.bodies[j].code;
                if !matches!(code[x], 0x66 | 0x60) {
                    continue;
                }
                let i = AbcReader::new(&code[x + 1..]).u30().unwrap();
                if a.pool.multiname(i).and_then(|m| a.pool.string(m.name)) != Some("stage") {
                    continue;
                }
                if code[x] == 0x66 {
                    if code[w[0].offset] != 0xd0 {
                        continue;
                    }
                    left = w[0].offset;
                }
                if end - left >= ins.len() {
                    code[left..end].fill(2);
                    code[left..left + ins.len()].copy_from_slice(&ins);
                }
            }
        }
        let mut public = a
            .pool
            .multinames
            .iter()
            .find(|m| {
                m.kind == 7
                    && a.pool
                        .namespace(m.ns)
                        .is_some_and(|ns| ns.kind == 22 && a.pool.string(ns.name) == Some(""))
            })
            .unwrap()
            .clone();
        let mut operands = Vec::new();
        for name in ["Host", "bind"] {
            a.pool.strings.push(name.into());
            public.name = a.pool.strings.len() as u32;
            a.pool.multinames.push(public.clone());
            operands.push(a.pool.multinames.len() as u32);
        }
        for c in &mut a.instances {
            let name = a
                .pool
                .string(a.pool.multiname(c.name).unwrap().name)
                .unwrap();
            // The timeline places a DefineEditText here despite the MovieClip slot.
            if name == "CommunityLeaderboard" {
                for tr in &mut c.traits {
                    if a.pool.string(a.pool.multiname(tr.name).unwrap().name)
                        == Some("LeaderboardTitleHeader")
                    {
                        if let swfdec_abc::model::TraitData::Slot { type_index, .. } = &mut tr.data
                        {
                            *type_index = 0;
                        }
                    }
                }
            }
            if !bindings[name].is_object() {
                continue;
            }
            let b = a.bodies.iter_mut().find(|b| b.method == c.iinit).unwrap();
            assert!(b.code.starts_with(&[0xd0, 0x30]));
            // Supply missing controls before super(), including later-frame symbols.
            let mut prefix = vec![0x60];
            use swfdec_abc::read::write_u32_buf as put;
            put(&mut prefix, operands[0]);
            prefix.extend([0xd0, 0x2c]);
            put(&mut prefix, a.pool.multiname(c.name).unwrap().name);
            prefix.push(0x4f);
            put(&mut prefix, operands[1]);
            prefix.push(2);
            for e in &mut b.exceptions {
                e.start += prefix.len() as u32;
                e.end += prefix.len() as u32;
                e.target += prefix.len() as u32;
            }
            b.code.splice(2..2, prefix);
            b.max_stack = b.max_stack.max(3);
        }
        body.truncate(off);
        body.extend(a.serialize());
        t.edited_body = Some(body);
    }
    movie.save(movie.header.compression).unwrap()
}

#[test]
#[ignore = "runs trusted Trove UI assets in AIR, see tests/air/host"]
fn real_ui_root_pairs() {
    let fixtures = PathBuf::from(env::var_os("SWF_FIXTURES").unwrap());
    let output = PathBuf::from(env::var_os("SWF_OUT").unwrap()).join("ui-pairs");
    fs::create_dir(&output).unwrap();
    let config: serde_json::Value =
        serde_json::from_str(include_str!("air/host/fixtures.json")).unwrap();
    for (name, case) in config.as_object().unwrap() {
        let class = case["class"].as_str().unwrap();
        let dir = output.join(name);
        fs::create_dir(&dir).unwrap();
        let original = fs::read(fixtures.join(name)).unwrap();
        let doc = Document::open("movie.swf".into(), original.clone(), Engine::Fd).unwrap();
        let root = doc.export(&dir, Output::ByDoAbc, None).unwrap();
        let rel = format!("{}.as", class.replace('.', "/"));
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("doabc.json")).unwrap()).unwrap();
        let roots: Vec<_> = manifest["roots"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["files"].as_array().unwrap().iter().any(|p| p == &rel))
            .collect();
        assert_eq!(roots.len(), 1);
        let unit = root
            .join(roots[0]["sourceRoot"].as_str().unwrap())
            .join(rel);
        let text = fs::read_to_string(&unit).unwrap();
        assert_eq!(text.matches("super();").count(), 1);
        fs::write(unit, text.replace("super();", "super(); this.alpha = 0.5;")).unwrap();
        let result = fs::read(doc.write_back(&root.join("doabc.json"), None).unwrap()).unwrap();
        let a = Swf::parse(&original).unwrap();
        let b = Swf::parse(&result).unwrap();
        assert_eq!(a.timeline.tags.len(), b.timeline.tags.len());
        let changed: Vec<_> = a
            .timeline
            .tags
            .iter()
            .zip(&b.timeline.tags)
            .enumerate()
            .filter_map(|(i, (x, y))| (x.body != y.body || x.code != y.code).then_some(i))
            .collect();
        assert_eq!(changed, [roots[0]["tagIndex"].as_u64().unwrap() as usize]);
        for (file, raw) in [("before.swf", original), ("after.swf", result)] {
            fs::write(dir.join(file), host_copy(&raw, &case["bindings"])).unwrap();
        }
    }
    let runner = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/air/host/compare.py");
    assert!(
        Command::new(env::var_os("SWF_PYTHON").unwrap_or_else(|| "python".into()))
            .arg(runner)
            .arg(output)
            .status()
            .unwrap()
            .success()
    );
}
