//! R-stage corpus checks: render every chat.swf body and report leftover
//! unimplemented markers; optionally dump individual bodies for oracle diffs.

use swfdec_abc::Abc;
use swfdec_core::{tags::code, Swf};

#[derive(Default)]
struct CorpusReport {
    bodies: usize,
    decoded: usize,
    graph_ok: usize,
    render_ok: usize,
    abc_parse_errors: usize,
    decode_errors: usize,
    graph_errors: usize,
    render_errors: usize,
    while_true_occurrences: usize,
    while_true_methods: usize,
    markers: [usize; 6],
    duplicate_markers: [usize; 2],
    duplicate_marker_locations: Vec<(usize, String)>,
    temporary_methods: usize,
    marker_methods: Vec<(usize, String)>,
    failures: Vec<(String, String, Option<usize>, Option<u32>, String)>,
}

fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c <= '\u{001f}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn write_corpus_report(path: &std::path::Path, report: &CorpusReport) -> std::io::Result<()> {
    let mut failures = String::new();
    for (i, (stage, location, body, method, error)) in report.failures.iter().enumerate() {
        if i != 0 {
            failures.push_str(",\n");
        }
        failures.push_str(&format!(
            "    {{\"stage\":{},\"location\":{},\"body_index\":{},\"method_index\":{},\"error\":{}}}",
            json_string(stage),
            json_string(location),
            body.map_or_else(|| "null".to_string(), |v| v.to_string()),
            method.map_or_else(|| "null".to_string(), |v| v.to_string()),
            json_string(error),
        ));
    }
    let markers = report
        .markers
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let marker_methods = report
        .marker_methods
        .iter()
        .map(|(marker, location)| {
            format!(
                "    {{\"marker\":{},\"location\":{}}}",
                json_string(MARKERS[*marker]),
                json_string(location),
            )
        })
        .collect::<Vec<_>>()
        .join(",\n");
    let duplicate_marker_locations = report
        .duplicate_marker_locations
        .iter()
        .map(|(marker, location)| {
            format!(
                "    {{\"marker\":{},\"location\":{}}}",
                json_string(["§§dup(", "§§dupsrc("][*marker]),
                json_string(location),
            )
        })
        .collect::<Vec<_>>()
        .join(",\n");
    let text = format!(
        "{{\n  \"input\": \"chat.swf\",\n  \"summary\": {{\"bodies\": {}, \"decoded\": {}, \"graph_ok\": {}, \"render_ok\": {}, \"abc_parse_errors\": {}, \"decode_errors\": {}, \"graph_errors\": {}, \"render_errors\": {}, \"while_true_occurrences\": {}, \"while_true_methods\": {}}},\n  \"markers_pop_loop_goto_multiname_swap_finddef\": [{}],\n  \"marker_methods\": [\n{}\n  ],\n  \"failures\": [\n{}\n  ]\n}}\n",
        report.bodies,
        report.decoded,
        report.graph_ok,
        report.render_ok,
        report.abc_parse_errors,
        report.decode_errors,
        report.graph_errors,
        report.render_errors,
        report.while_true_occurrences,
        report.while_true_methods,
        markers,
        marker_methods,
        failures,
    );
    let text = text.replacen(
        "  \"marker_methods\":",
        &format!(
            "  \"duplicate_marker_methods_dup_dupsrc\": [{}, {}],\n  \"duplicate_marker_locations\": [\n{}\n  ],\n  \"temporary_methods\": {},\n  \"marker_methods\":",
            report.duplicate_markers[0], report.duplicate_markers[1], duplicate_marker_locations, report.temporary_methods,
        ),
        1,
    );
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

fn chat_swf() -> Vec<u8> {
    let p = r"D:/Game/Steam/steamapps/common/Trove/Games/Trove/Live/extracted/ui/chat.swf";
    std::fs::read(p).expect("chat.swf present")
}

fn abc_of(tag: &swfdec_core::Tag) -> Option<Vec<u8>> {
    if tag.code == code::DO_ABC || tag.code == code::DO_ABC2 {
        if tag.code == code::DO_ABC2 {
            let mut pos = 4;
            while pos < tag.body.len() && tag.body[pos] != 0 {
                pos += 1;
            }
            Some(tag.body[pos + 1..].to_vec())
        } else {
            Some(tag.body.clone())
        }
    } else {
        None
    }
}

const MARKERS: [&str; 6] = [
    "\u{00a7}\u{00a7}pop()",
    "\u{00a7}\u{00a7}loop",
    "\u{00a7}\u{00a7}goto",
    "\u{00a7}\u{00a7}multiname",
    "\u{00a7}\u{00a7}swap",
    "\u{00a7}\u{00a7}finddef",
];

#[test]
fn render_corpus_markers() {
    let bytes = chat_swf();
    let swf = Swf::parse(&bytes).expect("parse chat.swf");
    let mut report = CorpusReport::default();
    let mut samples: Vec<String> = Vec::new();
    let mut string_switch_checked = false;
    let mut short_circuit_checked = false;
    let mut duplicate_stack_checked = false;
    let mut duplicate_local_checked = false;
    let mut duplicate_join_checked = false;

    fn walk(
        timeline: &swfdec_core::Timeline,
        prefix: &str,
        report: &mut CorpusReport,
        samples: &mut Vec<String>,
        string_switch_checked: &mut bool,
        short_circuit_checked: &mut bool,
        duplicate_stack_checked: &mut bool,
        duplicate_local_checked: &mut bool,
        duplicate_join_checked: &mut bool,
    ) {
        for (tag_index, tag) in timeline.tags.iter().enumerate() {
            let tag_path = if prefix.is_empty() {
                tag_index.to_string()
            } else {
                format!("{prefix}/{tag_index}")
            };
            if let Some(abc_bytes) = abc_of(tag) {
                let location = format!("tag={tag_path} abc=0");
                let abc = match Abc::parse(&abc_bytes) {
                    Ok(abc) => abc,
                    Err(error) => {
                        report.abc_parse_errors += 1;
                        report.failures.push((
                            "abc_parse".to_string(),
                            location,
                            None,
                            None,
                            error.to_string(),
                        ));
                        continue;
                    }
                };
                for (bix, body) in abc.bodies.iter().enumerate() {
                    report.bodies += 1;
                    let method_index = body.method;
                    let body_location = format!("{location} body={bix} method={method_index}");
                    assert!(
                        !body
                            .exceptions
                            .iter()
                            .any(|exception| exception.type_index == 0 && exception.name_index == 0),
                        "{body_location} has an all-zero exception entry; catch-all/finally preanalysis is required",
                    );
                    let insns = match swfdec_as3::insn::decode_insns(&body.code) {
                        Ok(insns) => insns,
                        Err(error) => {
                            report.decode_errors += 1;
                            report.failures.push((
                                "decode".to_string(),
                                body_location.clone(),
                                Some(bix),
                                Some(method_index),
                                error.to_string(),
                            ));
                            continue;
                        }
                    };
                    report.decoded += 1;
                    let tree = match swfdec_as3::fd::graph::decompile_body(
                        &abc, body, bix, &insns, "chat",
                    ) {
                        Ok(tree) => tree,
                        Err(error) => {
                            report.graph_errors += 1;
                            report.failures.push((
                                "graph".to_string(),
                                body_location.clone(),
                                Some(bix),
                                Some(method_index),
                                error.clone(),
                            ));
                            if samples.len() < 12 {
                                samples.push(format!("{body_location}: {error}"));
                            }
                            continue;
                        }
                    };
                    report.graph_ok += 1;
                    let ctx = swfdec_as3::fd::render::RenderCtx::default();
                    match swfdec_as3::fd::render::body_to_source(&tree, &ctx) {
                        Ok(text) => {
                            report.render_ok += 1;
                            report.temporary_methods += usize::from(text.contains("_temp_"));
                            for (index, marker) in ["§§dup(", "§§dupsrc("].iter().enumerate() {
                                report.duplicate_markers[index] +=
                                    usize::from(text.contains(marker));
                                if text.contains(marker) {
                                    report
                                        .duplicate_marker_locations
                                        .push((index, body_location.clone()));
                                }
                            }
                            if tag_path == "132" && bix == 280 {
                                assert_eq!(
                                    text.replace("\r\n", "\n"),
                                    concat!(
                                        "   switch(_loc1_)\n",
                                        "   {\n",
                                        "      case \" \":\n",
                                        "      case \"\\t\":\n",
                                        "      case \"\\r\":\n",
                                        "      case \"\\n\":\n",
                                        "      case \"\\f\":\n",
                                        "         return true;\n",
                                        "      default:\n",
                                        "         return false;\n",
                                        "   }\n",
                                    ),
                                    "chat.swf body 280 should decompile the generated lookup selector as a source-level switch",
                                );
                                *string_switch_checked = true;
                            }
                            if tag_path == "132" && bix == 61 {
                                assert_eq!(
                                    text.replace("\r\n", "\n"),
                                    concat!(
                                        "   return Boolean(this.layout.is3D) || ",
                                        "this.postLayoutTransformOffsets != null && ",
                                        "Boolean(this.postLayoutTransformOffsets.is3D);\n",
                                    ),
                                    "chat.swf body 61 should fold the duplicated short-circuit operands",
                                );
                                *short_circuit_checked = true;
                            }
                            if tag_path == "132" && bix == 71 {
                                assert!(
                                    !text.contains("§§pop()"),
                                    "chat.swf body 71 should retain the duplicated source under its receiver",
                                );
                                assert!(
                                    text.contains("_loc1_ = this._computedMatrix = new flash.geom.Matrix();"),
                                    "body 71 must store the same matrix to the field and the working local",
                                );
                                assert_eq!(text.matches("new flash.geom.Matrix()").count(), 1);
                                *duplicate_stack_checked = true;
                            }
                            if tag_path == "132" && bix == 74 {
                                assert!(
                                    !text.contains("§§pop()"),
                                    "chat.swf body 74 should retain the duplicated receiver after setlocal",
                                );
                                assert!(
                                    text.contains("_loc5_ = transformVector(this.layoutMatrix3D,_loc2_);")
                                        && text.contains("_loc5_.equals(_loc3_) == false"),
                                    "chat.swf body 74 lost the value used after the duplicate local store",
                                );
                                *duplicate_local_checked = true;
                            }
                            if tag_path == "132" && bix == 691 {
                                assert!(
                                    !text.contains("§§pop()"),
                                    "chat.swf body 691 should recover its duplicated receiver after the ternary join",
                                );
                                assert!(
                                    text.contains("_loc6_.applicationDomain ="),
                                    "chat.swf body 691 should use the saved LoaderContext local as the property receiver",
                                );
                                assert!(
                                    text.lines().any(|line| {
                                        (line.contains("_loc6_ = ")
                                            || line.contains("_loc6_:flash.system.LoaderContext = "))
                                            && line.contains("new flash.system.LoaderContext()")
                                    }),
                                    "chat.swf body 691 should keep the duplicated constructor as the local initializer",
                                );
                                assert!(
                                    !text.contains("_temp_"),
                                    "chat.swf body 691 should not emit the temporary used to carry the duplicated constructor",
                                );
                                *duplicate_join_checked = true;
                            }
                            let while_true_count = text.matches("while(true)").count();
                            report.while_true_occurrences += while_true_count;
                            if while_true_count > 0 {
                                report.while_true_methods += 1;
                            }
                            for (mi, marker) in MARKERS.iter().enumerate() {
                                if text.contains(marker) {
                                    report.markers[mi] += 1;
                                    report.marker_methods.push((mi, body_location.clone()));
                                    if samples.len() < 12 {
                                        samples.push(format!("{body_location}: {marker}"));
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            report.render_errors += 1;
                            report.failures.push((
                                "render".to_string(),
                                body_location.clone(),
                                Some(bix),
                                Some(method_index),
                                error.to_string(),
                            ));
                            if samples.len() < 12 {
                                samples.push(format!("{body_location}: {error}"));
                            }
                        }
                    }
                }
            }
            if let Some(sprite) = &tag.sprite {
                walk(
                    sprite,
                    &tag_path,
                    report,
                    samples,
                    string_switch_checked,
                    short_circuit_checked,
                    duplicate_stack_checked,
                    duplicate_local_checked,
                    duplicate_join_checked,
                );
            }
        }
    }

    walk(
        &swf.timeline,
        "",
        &mut report,
        &mut samples,
        &mut string_switch_checked,
        &mut short_circuit_checked,
        &mut duplicate_stack_checked,
        &mut duplicate_local_checked,
        &mut duplicate_join_checked,
    );
    assert!(string_switch_checked, "chat.swf body 280 was not checked");
    assert!(short_circuit_checked, "chat.swf body 61 was not checked");
    assert!(duplicate_stack_checked, "chat.swf body 71 was not checked");
    assert!(duplicate_local_checked, "chat.swf body 74 was not checked");
    assert!(duplicate_join_checked, "chat.swf body 691 was not checked");
    assert_eq!(
        report.duplicate_markers,
        [0, 0],
        "unresolved dup diagnostics: {:?}",
        report.duplicate_marker_locations
    );
    eprintln!(
        "render bodies={} decoded={} graph_ok={} render_ok={} errors(abc,decode,graph,render)=({},{},{},{}) while(true) occurrences={} methods={}",
        report.bodies,
        report.decoded,
        report.graph_ok,
        report.render_ok,
        report.abc_parse_errors,
        report.decode_errors,
        report.graph_errors,
        report.render_errors,
        report.while_true_occurrences,
        report.while_true_methods,
    );
    eprintln!(
        "markers(pop,loop,goto,multiname,swap,finddef)={:?}",
        report.markers
    );
    for sample in &samples {
        eprintln!("  {sample}");
    }
    eprintln!(
        "duplicate markers(dup,dupsrc)={:?} temporary_methods={}",
        report.duplicate_markers, report.temporary_methods,
    );
    if let Ok(path) = std::env::var("FD_FAILURES_OUT") {
        write_corpus_report(std::path::Path::new(&path), &report)
            .expect("write FD_FAILURES_OUT report");
        eprintln!("failure report: {path}");
    }
    assert!(report.bodies >= 1000);
}

/// Dump the rendered source of the first `n` bodies whose method has a
/// resolvable name, for eyeball diffs against the FFDec export.
#[test]
fn dump_named_bodies() {
    let bytes = chat_swf();
    let swf = Swf::parse(&bytes).expect("parse chat.swf");
    let want: usize = std::env::var("DUMP_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let want_body: Option<usize> = std::env::var("DUMP_BODY").ok().and_then(|v| v.parse().ok());
    let mut dumped = 0usize;

    fn walk(
        timeline: &swfdec_core::Timeline,
        want: usize,
        want_body: Option<usize>,
        dumped: &mut usize,
    ) {
        for tag in &timeline.tags {
            if let Some(abc_bytes) = abc_of(tag) {
                if let Ok(abc) = Abc::parse(&abc_bytes) {
                    for (bix, body) in abc.bodies.iter().enumerate() {
                        if *dumped >= want {
                            return;
                        }
                        if let Some(wb) = want_body {
                            if bix != wb {
                                continue;
                            }
                        }
                        let Ok(insns) = swfdec_as3::insn::decode_insns(&body.code) else {
                            continue;
                        };
                        let Ok(tree) =
                            swfdec_as3::fd::graph::decompile_body(&abc, body, bix, &insns, "chat")
                        else {
                            continue;
                        };
                        let ctx = swfdec_as3::fd::render::RenderCtx::default();
                        let Ok(text) = swfdec_as3::fd::render::body_to_source(&tree, &ctx) else {
                            continue;
                        };
                        let mi = body.method as usize;
                        let mname = abc
                            .methods
                            .get(mi)
                            .map(|m| abc.pool.string(m.name).unwrap_or("").to_string())
                            .unwrap_or_default();
                        eprintln!("=== body {bix} method#{mi} name={mname:?} ===");
                        eprintln!("{text}");
                        *dumped += 1;
                    }
                }
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite, want, want_body, dumped);
            }
        }
    }
    walk(&swf.timeline, want, want_body, &mut dumped);
}
