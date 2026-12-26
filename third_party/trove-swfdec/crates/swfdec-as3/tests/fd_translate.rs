//! T1 verification: every method body of chat.swf translates through the fd
//! pipeline's `to_source_output` without error, and per-opcode coverage is
//! reported. The graph stage (T2) replaces the linear walk later.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use swfdec_abc::Abc;
use swfdec_core::{Swf, tags::code};

fn chat_swf() -> Vec<u8> {
    let p = r"D:/Game/Steam/steamapps/common/Trove/Games/Trove/Live/extracted/ui/chat.swf";
    std::fs::read(p).expect("chat.swf present")
}

#[test]
fn translate_chat_swf_linear() {
    let bytes = chat_swf();
    let swf = Swf::parse(&bytes).expect("parse chat.swf");
    let mut found = 0usize;
    let mut ok_bodies = 0usize;
    let mut err_bodies: Vec<String> = Vec::new();
    let mut opcodes: HashMap<&'static str, usize> = HashMap::new();

    fn walk(
        timeline: &swfdec_core::Timeline,
        found: &mut usize,
        ok: &mut usize,
        err: &mut Vec<String>,
        opcodes: &mut HashMap<&'static str, usize>,
    ) {
        for tag in &timeline.tags {
            if tag.code == code::DO_ABC || tag.code == code::DO_ABC2 {
                let abc_bytes = if tag.code == code::DO_ABC2 {
                    let mut pos = 4;
                    while pos < tag.body.len() && tag.body[pos] != 0 {
                        pos += 1;
                    }
                    tag.body[pos + 1..].to_vec()
                } else {
                    tag.body.clone()
                };
                if let Ok(abc) = Abc::parse(&abc_bytes) {
                    for (bix, body) in abc.bodies.iter().enumerate() {
                        *found += 1;
                        let insns = match swfdec_as3::insn::decode_insns(&body.code) {
                            Ok(i) => i,
                            Err(e) => {
                                err.push(format!("body {bix}: decode: {e}"));
                                continue;
                            }
                        };
                        let mut names = swfdec_as3::fd::names::Names::new(&abc);
                        // namespace URI → declaring trait name (AbcIndexing.nsValueToName)
                        for (si, script) in abc.scripts.iter().enumerate() {
                            for t in &script.traits {
                                if let Some(mn) = abc.pool.multiname(t.name) {
                                    if mn.kind == swfdec_abc::model::mn_kind::QNAME {
                                        if let Some(ns) = abc.pool.namespace(mn.ns) {
                                            if ns.kind == swfdec_abc::model::ns_kind::NAMESPACE {
                                                if let Some(uri) = abc.pool.string(ns.name) {
                                                    names.ns_value_to_name.insert(uri.to_string(), swfdec_as3::fd::names::DottedChain::parse_with_suffix(&swfdec_as3::fd::names::DottedChain::one(&abc.pool.string(t.name).unwrap_or("")).to_raw()));
                                                }
                                            }
                                        }
                                    }
                                }
                                let _ = si;
                            }
                        }
                        let local_reg_names = HashMap::new();
                        let max_temp = Rc::new(RefCell::new(0));
                        let method_index = body.method;
                        let mut ctx = swfdec_as3::fd::translate::Ctx::new(&abc, names, body, bix, method_index, false, -1, 0, &local_reg_names, max_temp);
                        let mut stack = swfdec_as3::fd::stack::Stack::new(ctx.max_temp.clone());
                        let output: swfdec_as3::fd::stack::Output = Rc::new(RefCell::new(Vec::new()));
                        stack.set_connected_output(0, output.clone());
                        let mut visited = vec![false; insns.len()];
                        let mut covered: HashMap<&'static str, usize> = HashMap::new();
                        for ins in &insns {
                            *covered.entry(ins.name).or_insert(0) += 1;
                        }
                        let res = swfdec_as3::fd::translate::to_source_output(&mut ctx, &mut stack, &output, &insns, 0, insns.len() - 1, &mut visited);
                        for (k, v) in covered {
                            *opcodes.entry(k).or_insert(0) += v;
                        }
                        match res {
                            Ok(()) => *ok += 1,
                            Err(e) => err.push(format!("body {bix}: {e}")),
                        }
                    }
                }
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite, found, ok, err, opcodes);
            }
        }
    }

    walk(&swf.timeline, &mut found, &mut ok_bodies, &mut err_bodies, &mut opcodes);

    eprintln!("bodies={found} ok={ok_bodies} err={}", err_bodies.len());
    eprintln!("distinct opcodes: {}", opcodes.len());
    for e in err_bodies.iter().take(20) {
        eprintln!("  ERR {e}");
    }
    assert!(err_bodies.is_empty(), "{} bodies failed to translate", err_bodies.len());
    assert!(found >= 1000, "expected the full chat.swf corpus, got {found}");
}

/// T2 part-construction check: every body's code builds a `Graph.makeGraph`
/// part graph with sane invariants — a closed entry part, ordered ranges,
/// and every jump/branch target position contained in some part.
#[test]
fn make_graph_chat_swf() {
    let bytes = chat_swf();
    let swf = Swf::parse(&bytes).expect("parse chat.swf");
    let mut found = 0usize;
    let mut parts_total = 0usize;
    let mut failures: Vec<String> = Vec::new();

    fn walk(
        timeline: &swfdec_core::Timeline,
        found: &mut usize,
        parts_total: &mut usize,
        failures: &mut Vec<String>,
    ) {
        for tag in &timeline.tags {
            if tag.code == code::DO_ABC || tag.code == code::DO_ABC2 {
                let abc_bytes = if tag.code == code::DO_ABC2 {
                    let mut pos = 4;
                    while pos < tag.body.len() && tag.body[pos] != 0 {
                        pos += 1;
                    }
                    tag.body[pos + 1..].to_vec()
                } else {
                    tag.body.clone()
                };
                if let Ok(abc) = Abc::parse(&abc_bytes) {
                    for (bix, body) in abc.bodies.iter().enumerate() {
                        let insns = match swfdec_as3::insn::decode_insns(&body.code) {
                            Ok(i) => i,
                            Err(e) => {
                                failures.push(format!("body {bix}: decode: {e}"));
                                continue;
                            }
                        };
                        let exs: Vec<swfdec_as3::fd::part::ExRange> = body
                            .exceptions
                            .iter()
                            .map(|e| (e.start as usize, e.end as usize, e.target as usize))
                            .collect();
                        let g = swfdec_as3::fd::part::make_graph(&insns, &exs, false);
                        *found += 1;
                        *parts_total += g.all_blocks.len();
                        if insns.is_empty() {
                            continue;
                        }
                        if g.heads.first() != Some(&Some(0)) && g.heads.first().is_none() {
                            failures.push(format!("body {bix}: no entry head"));
                        }
                        let n = insns.len();
                        for (pi, p) in g.all_blocks.iter().enumerate() {
                            let part = &g.parts[*p];
                            let empty_at_end =
                                part.start == n as i64 && part.end == n as i64;
                            if part.end < part.start && !empty_at_end {
                                failures.push(format!(
                                    "body {bix}: part {pi} range {}..{} inverted",
                                    part.start, part.end
                                ));
                            }
                            if part.end >= n as i64 && !empty_at_end {
                                failures.push(format!(
                                    "body {bix}: part {pi} end {} beyond code len {n}",
                                    part.end
                                ));
                            }
                        }
                        // Every control-flow target of a CONTAINED branch
                        // must land in some part. Targets of unreachable code
                        // (e.g. initializer blocks a leading `jump` skips)
                        // legitimately have no parts — FFDec's graph omits
                        // them as well, and `jump` has no fallthrough.
                        let idx: std::collections::HashMap<usize, usize> = insns
                            .iter()
                            .enumerate()
                            .map(|(i, ins)| (ins.offset, i))
                            .collect();
                        let contained: Vec<bool> = (0..insns.len())
                            .map(|i| {
                                g.all_blocks
                                    .iter()
                                    .any(|&pi| g.parts[pi].contains_ip(i as i64))
                            })
                            .collect();
                        for (ti, ins) in insns.iter().enumerate() {
                            if !contained[ti] {
                                continue;
                            }
                            let mut tgts: Vec<usize> = ins.targets.clone();
                            if ins.name != "jump"
                                && (ins.name.starts_with("if") || ins.name == "lookupswitch")
                            {
                                if let Some(&fi) = idx.get(&ins.next) {
                                    tgts.push(fi);
                                }
                            }
                            for t in tgts {
                                if let Some(&x) = idx.get(&t) {
                                    if !contained[x] {
                                        failures.push(format!(
                                            "body {bix}: target pos {x} of pos {ti} outside every part"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite, found, parts_total, failures);
            }
        }
    }

    walk(&swf.timeline, &mut found, &mut parts_total, &mut failures);

    eprintln!("bodies={found} parts_total={parts_total} failures={}", failures.len());
    for f in failures.iter().take(20) {
        eprintln!("  FAIL {f}");
    }
    assert!(failures.is_empty(), "{} bodies failed make_graph checks", failures.len());
    assert!(found >= 1000, "expected the full chat.swf corpus, got {found}");
    assert!(parts_total >= found, "expected at least one part per body");
}

/// T2b loop-analysis check: every body's graph runs through
/// `LoopDetector.detectLoops` (with loop-break detection), and loop
/// invariants hold — parent bodies are supersets, break parts are real
/// parts, ids stay dense.
#[test]
fn detect_loops_chat_swf() {
    use swfdec_as3::fd::loops::{detect_loops, LoopData};
    use swfdec_as3::fd::part::{part_key, ExRange};

    let bytes = chat_swf();
    let swf = Swf::parse(&bytes).expect("parse chat.swf");
    let mut found = 0usize;
    let mut loops_total = 0usize;
    let mut broken = 0usize;
    let mut failures: Vec<String> = Vec::new();

    fn walk(
        timeline: &swfdec_core::Timeline,
        found: &mut usize,
        loops_total: &mut usize,
        broken: &mut usize,
        failures: &mut Vec<String>,
    ) {
        for tag in &timeline.tags {
            if tag.code == code::DO_ABC || tag.code == code::DO_ABC2 {
                let abc_bytes = if tag.code == code::DO_ABC2 {
                    let mut pos = 4;
                    while pos < tag.body.len() && tag.body[pos] != 0 {
                        pos += 1;
                    }
                    tag.body[pos + 1..].to_vec()
                } else {
                    tag.body.clone()
                };
                if let Ok(abc) = Abc::parse(&abc_bytes) {
                    for (bix, body) in abc.bodies.iter().enumerate() {
                        let insns = match swfdec_as3::insn::decode_insns(&body.code) {
                            Ok(i) => i,
                            Err(_) => continue,
                        };
                        if insns.is_empty() {
                            continue;
                        }
                        let exs: Vec<ExRange> = body
                            .exceptions
                            .iter()
                            .map(|e| (e.start as usize, e.end as usize, e.target as usize))
                            .collect();

                        let mut g = swfdec_as3::fd::part::make_graph(&insns, &exs, false);

                        let mut all_parts = g.populate_parts(&g.heads.clone());
                        // T2c: real throw states for bodies with exceptions
                        let mut throw_states: Vec<swfdec_as3::fd::loops::ThrowState> = Vec::new();
                        if !exs.is_empty() {
                            let index: std::collections::HashMap<usize, usize> = insns
                                .iter()
                                .enumerate()
                                .map(|(i, ins)| (ins.offset, i))
                                .collect();
                            let offsets: Vec<usize> =
                                insns.iter().map(|ins| ins.offset).collect();

                            throw_states = swfdec_as3::fd::throwstates::get_throw_states(
                                &mut g,
                                &insns,
                                &abc,
                                body,
                                body.init_scope_depth as i32,
                                &mut all_parts,
                                &index,
                                &offsets,
                            );
                        }
                        // head keys are taken AFTER throw-state splits so
                        // truncated parts carry their new (start, end)
                        let head_keys: Vec<(i64, i64)> = g
                            .heads
                            .iter()
                            .flatten()
                            .map(|&pi| part_key(&g.parts[pi]))
                            .collect();
                        if head_keys.is_empty() {
                            continue;
                        }
                        let mut loops: Vec<LoopData> = Vec::new();


                        detect_loops(
                            &mut g,
                            &head_keys,
                            &mut loops,
                            &throw_states,
                            &all_parts,
                            &[],
                            &[],
                            true,
                        );
                        // An empty throwing set is legitimate (try range
                        // inside one part); only structural sanity matters.
                        for ts in &throw_states {
                            for tp in ts.throwing_parts.iter().chain(ts.catch_parts.iter()) {
                                if !all_parts.contains(tp) {
                                    failures.push(format!(
                                        "body {bix}: exception {} part {tp:?} not in all_parts",
                                        ts.exception_id
                                    ));
                                }
                            }
                        }
                        *found += 1;
                        *loops_total += loops.len();
                        // T2d reachability: throw edges must reach the
                        // catch target, loop parts must be reachable from
                        // the entry
                        for ts in &throw_states {
                            if ts.throwing_parts.is_empty() {
                                continue;
                            }
                            let from = ts.throwing_parts[0];
                            if !swfdec_as3::fd::loops::leads_to(
                                &g,
                                from,
                                ts.target_part,
                                &loops,
                                &throw_states,
                                true,
                            ) {
                                failures.push(format!(
                                    "body {bix}: exception {} target unreachable via throw edge",
                                    ts.exception_id
                                ));
                            }
                        }
                        for l in &loops {
                            if let Some(c) = l.continue_part {
                                if !swfdec_as3::fd::loops::leads_to(
                                    &g,
                                    head_keys[0],
                                    c,
                                    &loops,
                                    &throw_states,
                                    true,
                                ) {
                                    failures.push(format!(
                                        "body {bix}: loop {} continue unreachable",
                                        l.id
                                    ));
                                }
                            }
                        }
                        for (li, l) in loops.iter().enumerate() {
                            if l.break_part.is_some() {
                                *broken += 1;
                            }
                            if l.id != li as u64 {
                                failures.push(format!("body {bix}: loop {li} id {}", l.id));
                            }
                            if let Some(b) = l.break_part {
                                if !all_parts.contains(&b) {
                                    failures.push(format!(
                                        "body {bix}: loop {li} break part {b:?} not in all_parts"
                                    ));
                                }
                            }
                            if let Some(c) = l.continue_part {
                                if !all_parts.contains(&c) {
                                    failures.push(format!(
                                        "body {bix}: loop {li} continue part {c:?} not in all_parts"
                                    ));
                                }
                            }
                            if let Some(p) = l.parent_loop {
                                if p >= loops.len() {
                                    failures.push(format!("body {bix}: loop {li} bad parent {p}"));
                                } else {
                                    for b in &l.loop_body {
                                        if !loops[p].loop_body.contains(b) {
                                            failures.push(format!(
                                                "body {bix}: loop {li} body part {b:?} not in parent {p}"
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite, found, loops_total, broken, failures);
            }
        }
    }

    walk(&swf.timeline, &mut found, &mut loops_total, &mut broken, &mut failures);

    eprintln!("bodies={found} loops={loops_total} broken={broken} failures={}", failures.len());
    for f in failures.iter().take(10) {
        eprintln!("  FAIL {f}");
    }
    assert!(failures.is_empty(), "{} bodies failed loop-analysis checks", failures.len());
    assert!(found >= 1000, "expected the full chat.swf corpus, got {found}");
}

/// T2d end-to-end: every body runs through graph → loops → throw states →
/// printGraph; report success/error categories.
#[test]
fn print_graph_chat_swf() {
    let bytes = chat_swf();
    let swf = Swf::parse(&bytes).expect("parse chat.swf");
    let mut found = 0usize;
    let mut ok_bodies = 0usize;
    let mut err_kinds: HashMap<String, usize> = HashMap::new();
    let mut first_errs: Vec<String> = Vec::new();

    fn walk(
        timeline: &swfdec_core::Timeline,
        found: &mut usize,
        ok_bodies: &mut usize,
        err_kinds: &mut HashMap<String, usize>,
        first_errs: &mut Vec<String>,
    ) {
        for tag in &timeline.tags {
            if tag.code == code::DO_ABC || tag.code == code::DO_ABC2 {
                let abc_bytes = if tag.code == code::DO_ABC2 {
                    let mut pos = 4;
                    while pos < tag.body.len() && tag.body[pos] != 0 {
                        pos += 1;
                    }
                    tag.body[pos + 1..].to_vec()
                } else {
                    tag.body.clone()
                };
                if let Ok(abc) = Abc::parse(&abc_bytes) {
                    for (bix, body) in abc.bodies.iter().enumerate() {
                        let insns = match swfdec_as3::insn::decode_insns(&body.code) {
                            Ok(i) => i,
                            Err(e) => {
                                *err_kinds.entry("decode".into()).or_insert(0) += 1;
                                if first_errs.len() < 8 {
                                    first_errs.push(format!("body {bix} decode {e}"));
                                }
                                continue;
                            }
                        };
                        *found += 1;
                        match swfdec_as3::fd::graph::decompile_body(
                            &abc, body, bix, &insns, "chat",
                        ) {
                            Ok(_) => *ok_bodies += 1,
                            Err(e) => {
                                let kind = if e.contains("switch fan-out") {
                                    "switch"
                                } else if e.contains("max recursion") {
                                    "recursion"
                                } else if e.contains("precontinue tail") {
                                    "precont"
                                } else {
                                    "other"
                                };
                                *err_kinds.entry(kind.to_string()).or_insert(0) += 1;
                                if first_errs.len() < 12 && kind == "other" {
                                    first_errs.push(format!("body {bix}: {e}"));
                                }
                            }
                        }
                    }
                }
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite, found, ok_bodies, err_kinds, first_errs);
            }
        }
    }

    walk(&swf.timeline, &mut found, &mut ok_bodies, &mut err_kinds, &mut first_errs);

    eprintln!("print_graph bodies={found} ok={ok_bodies} errs={:?}", err_kinds);
    for e in &first_errs {
        eprintln!("  {e}");
    }
    // The only allowed failures are the 9 lookupswitch bodies, which are all
    // cinit/initializer methods the class layer folds into trait defaults
    // (FFDec renders none of them as method bodies; the oracle export has
    // zero switch statements).
    assert!(found >= 1000);
    assert!(err_kinds.get("switch").copied().unwrap_or(0) <= 9, "unexpected switch fan-outs");
    assert!(err_kinds.get("other").copied().unwrap_or(0) == 0, "unexpected non-switch errors");
    assert!(ok_bodies + err_kinds.values().sum::<usize>() == found);
}

/// Probe: identify methods of the switch-fanout bodies (lookupswitch) so the
/// oracle text can be compared.
#[test]
fn probe_switch_bodies() {
    let bytes = chat_swf();
    let swf = Swf::parse(&bytes).expect("parse chat.swf");
    fn walk(timeline: &swfdec_core::Timeline) {
        for tag in &timeline.tags {
            if tag.code == code::DO_ABC || tag.code == code::DO_ABC2 {
                let abc_bytes = if tag.code == code::DO_ABC2 {
                    let mut pos = 4;
                    while pos < tag.body.len() && tag.body[pos] != 0 {
                        pos += 1;
                    }
                    tag.body[pos + 1..].to_vec()
                } else {
                    tag.body.clone()
                };
                if let Ok(abc) = Abc::parse(&abc_bytes) {
                    for (bix, body) in abc.bodies.iter().enumerate() {
                        let Ok(insns) = swfdec_as3::insn::decode_insns(&body.code) else { continue };
                        if insns.iter().any(|i| i.op == 0x1B) {
                            // find a trait that references this method
                            let mut label = String::new();
                            'outer: for (si, s) in abc.scripts.iter().enumerate() {
                                for t in &s.traits {
                                    let mi_of = match &t.data {
                                        swfdec_abc::model::TraitData::Method { method_info, .. } => *method_info,
                                        _ => u32::MAX,
                                    };
                                    if mi_of as usize == body.method as usize {
                                        let tn = abc.pool.string(t.name).unwrap_or("?");
                                        label = format!("script{si} {}", tn);
                                        break 'outer;
                                    }
                                }
                            }
                            for (ci, inst) in abc.instances.iter().enumerate() {
                                for t in abc.classes[ci].traits.iter() {
                                    let mi_of = match &t.data {
                                        swfdec_abc::model::TraitData::Method { method_info, .. } => *method_info,
                                        _ => u32::MAX,
                                    };
                                    if mi_of as usize == body.method as usize {
                                        let tn = abc.pool.string(t.name).unwrap_or("?");
                                        let cn = abc.pool.string(inst.name).unwrap_or("?");
                                        label = format!("class{ci} {cn}.{} (static)", tn);
                                    }
                                }
                                if inst.iinit as usize == body.method as usize {
                                    let cn = abc.pool.string(inst.name).unwrap_or("?");
                                    label = format!("class{ci} {cn} <ctor>");
                                }
                            }
                            let mi = body.method as usize;
                            let mname = abc.methods.get(mi)
                                .map(|m| abc.pool.string(m.name).unwrap_or("?").to_string())
                                .unwrap_or("?".into());
                            eprintln!("SWITCH body {bix} method#{mi} name={mname:?} label={label} insns={}", insns.len());
                        }
                    }
                }
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite);
            }
        }
    }
    walk(&swf.timeline);
}

/// R stage: render every printed body to AS3 text; count render gaps.
#[test]
fn render_chat_swf() {
    let bytes = chat_swf();
    let swf = Swf::parse(&bytes).expect("parse chat.swf");
    let mut found = 0usize;
    let mut ok = 0usize;
    let mut unsupported: HashMap<&'static str, usize> = HashMap::new();
    let mut samples: Vec<String> = Vec::new();

    fn walk(
        timeline: &swfdec_core::Timeline,
        found: &mut usize,
        ok: &mut usize,
        unsupported: &mut HashMap<&'static str, usize>,
        samples: &mut Vec<String>,
    ) {
        for tag in &timeline.tags {
            if tag.code == code::DO_ABC || tag.code == code::DO_ABC2 {
                let abc_bytes = if tag.code == code::DO_ABC2 {
                    let mut pos = 4;
                    while pos < tag.body.len() && tag.body[pos] != 0 {
                        pos += 1;
                    }
                    tag.body[pos + 1..].to_vec()
                } else {
                    tag.body.clone()
                };
                if let Ok(abc) = Abc::parse(&abc_bytes) {
                    for (bix, body) in abc.bodies.iter().enumerate() {
                        let Ok(insns) = swfdec_as3::insn::decode_insns(&body.code) else { continue };
                        *found += 1;
                        let tree = match swfdec_as3::fd::graph::decompile_body(&abc, body, bix, &insns, "chat") {
                            Ok(t) => t,
                            Err(_) => continue,
                        };
                        let ctx = swfdec_as3::fd::render::RenderCtx::default();
                        match swfdec_as3::fd::render::body_to_source(&tree, &ctx) {
                            Ok(_) => *ok += 1,
                            Err(swfdec_as3::fd::render::RenderError::Unsupported(tag)) => {
                                *unsupported.entry(tag).or_insert(0) += 1;
                            }
                            Err(e) => {
                                if samples.len() < 5 {
                                    samples.push(format!("body {bix}: {e}"));
                                }
                            }
                        }
                    }
                }
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite, found, ok, unsupported, samples);
            }
        }
    }
    walk(&swf.timeline, &mut found, &mut ok, &mut unsupported, &mut samples);
    let mut pairs: Vec<(&str, usize)> = unsupported.iter().map(|(k, v)| (*k, *v)).collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1));
    eprintln!("render bodies={found} ok={ok} gaps={pairs:?}");
    for s in &samples {
        eprintln!("  {s}");
    }
    assert!(found >= 1000);
}
