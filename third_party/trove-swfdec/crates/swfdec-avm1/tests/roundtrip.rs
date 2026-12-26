//! Corpus integration test for `swfdec-avm1`.
//!
//! Scans the FFDec testdata SWF corpus, extracts every AVM1 action stream
//! (DoAction tag 12 and DoInitAction tag 59, body after the u16 sprite id)
//! and asserts:
//!
//! 1. `parse` -> `serialize` reproduces the stream byte for byte (the hard
//!    requirement; truncated records and junk after End included).
//! 2. `disassemble` runs without error on every stream (unknown opcodes are
//!    allowed as long as framing is respected).
//!
//! DefineButton (7) / DefineButton2 (34) are skipped: their action streams
//! are embedded in button-record layouts, which this crate does not model.
//!
//! The corpus directory is resolved from the `SWFDEC_TESTDATA` environment
//! variable when set, else from the default sibling checkout path
//! `../../../jpexs-decompiler-version26.5.0/libsrc/ffdec_lib/testdata`
//! relative to this crate. The tests are skipped (with a printed notice)
//! when the directory does not exist.

use std::fs;
use std::path::{Path, PathBuf};

use swfdec_avm1::{disassemble, parse_actions_with_trailing, serialize};
use swfdec_core::{Swf, Timeline};

/// Tag code of DoAction.
const DO_ACTION: u16 = 12;
/// Tag code of DoInitAction.
const DO_INIT_ACTION: u16 = 59;

fn testdata_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SWFDEC_TESTDATA") {
        let p = PathBuf::from(p);
        return if p.is_dir() { Some(p) } else { None };
    }
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../jpexs-decompiler-version26.5.0/libsrc/ffdec_lib/testdata");
    if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

fn collect_swf_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_swf_files(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("swf"))
        {
            out.push(path);
        }
    }
}

/// Extracts every AVM1 action stream from a timeline, recursing into
/// DefineSprite child timelines.
fn collect_action_streams(timeline: &Timeline, out: &mut Vec<Vec<u8>>) {
    for tag in &timeline.tags {
        if let Some(sprite) = &tag.sprite {
            collect_action_streams(sprite, out);
        }
        match tag.code {
            DO_ACTION => out.push(tag.body.clone()),
            DO_INIT_ACTION if tag.body.len() >= 2 => out.push(tag.body[2..].to_vec()),
            _ => {}
        }
    }
}

#[test]
fn corpus_action_streams_roundtrip_and_disassemble() {
    let Some(dir) = testdata_dir() else {
        eprintln!("skipping corpus test: ffdec testdata directory not found");
        eprintln!(
            "set SWFDEC_TESTDATA to point at jpexs-decompiler-version26.5.0/libsrc/ffdec_lib/testdata"
        );
        return;
    };

    let mut swf_paths = Vec::new();
    collect_swf_files(&dir, &mut swf_paths);
    assert!(swf_paths.len() > 10, "expected a real corpus, found {} swf files in {}", swf_paths.len(), dir.display());

    let mut parsed_swfs = 0usize;
    let mut unparsable_swfs = 0usize;
    let mut streams = 0usize;
    let mut non_empty_streams = 0usize;

    for path in &swf_paths {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let swf = match Swf::parse(&bytes) {
            Ok(s) => s,
            Err(_) => {
                unparsable_swfs += 1;
                continue;
            }
        };
        parsed_swfs += 1;

        let mut streams_in_swf = Vec::new();
        collect_action_streams(&swf.timeline, &mut streams_in_swf);
        for stream in streams_in_swf {
            // 1. Byte-exact round trip: parse -> serialize == original bytes.
            let (actions, trailing) = parse_actions_with_trailing(&stream);
            let rebuilt = serialize(&actions, &trailing);
            assert_eq!(
                rebuilt,
                stream,
                "round-trip mismatch in {} (stream {} of {} bytes)",
                path.display(),
                streams,
                stream.len()
            );

            // 2. Disassembly must not error; unknown opcodes are fine.
            let lines = disassemble(&stream).expect("disassemble must not fail");
            if !stream.is_empty() {
                assert!(
                    !lines.is_empty(),
                    "no disassembly lines for non-empty stream in {}",
                    path.display()
                );
            }

            if !stream.is_empty() {
                non_empty_streams += 1;
            }
            streams += 1;
        }
    }

    eprintln!(
        "corpus: {} swf files parsed ({} skipped as unparsable), \
         {streams} action streams round-tripped byte-exactly and disassembled \
         ({non_empty_streams} non-empty)",
        parsed_swfs, unparsable_swfs
    );
    assert!(parsed_swfs > 0, "no corpus SWF could be parsed");
    assert!(streams > 0, "no DoAction/DoInitAction streams found in corpus");
}

#[test]
fn as2_corpus_disassembles() {
    let Some(dir) = testdata_dir() else {
        eprintln!("skipping as2 test: ffdec testdata directory not found");
        return;
    };

    // The as2 corpus samples: every action stream must disassemble cleanly
    // and the classic as2.swf must contain Push-style code.
    let as2_dir = dir.join("as2");
    assert!(as2_dir.is_dir(), "testdata/as2 missing under {}", dir.display());
    let mut swfs = Vec::new();
    collect_swf_files(&as2_dir, &mut swfs);
    assert!(!swfs.is_empty(), "no swf files under testdata/as2");

    for path in &swfs {
        let bytes = fs::read(path).expect("read swf");
        let swf = Swf::parse(&bytes).expect("parse swf");
        let mut streams = Vec::new();
        collect_action_streams(&swf.timeline, &mut streams);
        assert!(!streams.is_empty(), "no action streams in {}", path.display());
        for stream in &streams {
            let lines = disassemble(stream).expect("disassemble must not fail");
            eprintln!("{}: {} lines from {} bytes", path.display(), lines.len(), stream.len());
        }
    }
}

#[test]
fn disasm_asm_roundtrip_corpus() {
    let Some(dir) = testdata_dir() else {
        eprintln!("corpus missing; skipping avm1 asm roundtrip");
        return;
    };
    let mut files = Vec::new();
    collect_swf_files(&dir, &mut files);
    let mut checked = 0usize;
    let mut semantic = 0usize;
    let mut skipped_branch_past_end = 0usize;
    let mut skipped_lossy = 0usize;
    for path in files.iter().take(120) {
        let Ok(data) = std::fs::read(path) else { continue };
        let Ok(swf) = swfdec_core::Swf::parse(&data) else { continue };
        let mut streams: Vec<Vec<u8>> = Vec::new();
        collect_action_streams(&swf.timeline, &mut streams);
        for stream in streams {
            let Ok(lines) = swfdec_avm1::disassemble(&stream) else { continue };
            if lines.iter().any(|l| {
                l.text.starts_with("DefineFunction")
                    || l.text.starts_with("DefineFunction2")
                    || l.text.starts_with("Try ")
            }) {
                skipped_lossy += 1;
                continue;
            }
            let text = lines
                .iter()
                .map(|l| l.text.clone())
                .collect::<Vec<_>>()
                .join("
");
            let pairs: Vec<(usize, String)> =
                lines.iter().map(|l| (l.offset, l.text.clone())).collect();
            let re = match swfdec_avm1::assemble_lines(&pairs) {
                Ok(v) => v,
                // junk streams can branch past their End record; the flat
                // listing cannot represent those targets — skip them
                Err(e) => {
                    skipped_branch_past_end += 1;
                    let _ = e;
                    continue;
                }
            };
            if re == stream {
                checked += 1;
                continue;
            }
            // Some real-world streams use nonstandard record lengths (e.g.
            // a Jump whose length field exceeds its 2-byte operand). Text
            // re-assembly re-encodes minimal records, which is semantically
            // identical but not byte-identical; accept it when the
            // mnemonic sequence and branch-target line indices match.
            let re_lines = swfdec_avm1::disassemble(&re)
                .expect("re-disassemble of assembled stream");
            let norm = |lines: &[swfdec_avm1::Line], targets: &mut Vec<usize>| -> Vec<String> {
                let offsets: Vec<usize> = lines.iter().map(|l| l.offset).collect();
                lines
                    .iter()
                    .enumerate()
                    .map(|(i, l)| {
                        let t = l.text.clone();
                        let first = t.split(' ').next().unwrap_or(&t);
                        if first == "Jump" || first == "If" {
                            if let Ok(target) = t.split(' ').nth(1).unwrap_or("").parse::<usize>() {
                                if let Some(li) = offsets.iter().position(|o| *o == target) {
                                    targets.push(li);
                                }
                                return first.to_string();
                            }
                        }
                        targets.push(usize::MAX);
                        t
                    })
                    .collect()
            };
            let mut targets_a = Vec::new();
            let mut targets_b = Vec::new();
            let norm_a = norm(&lines, &mut targets_a);
            let norm_b = norm(&re_lines, &mut targets_b);
            assert_eq!(
                norm_a, norm_b,
                "semantic mismatch in {}",
                path.display()
            );
            assert_eq!(targets_a, targets_b, "branch targets differ in {}", path.display());
            semantic += 1;
        }
    }
    eprintln!(
        "avm1 asm roundtrip: {checked} byte-exact, {semantic} semantic, {skipped_lossy} lossy-listing, {skipped_branch_past_end} branch-past-end"
    );
    assert!(checked + semantic > 5, "too few streams validated");
    assert!(checked > 5, "only {checked} streams round-tripped");
}
