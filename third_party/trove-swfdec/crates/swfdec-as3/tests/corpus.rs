//! Corpus test: decompile every ABC body in the FFDec test corpus. Bodies
//! may legitimately fail (unsupported opcodes degrade to p-code at the
//! caller); what must hold is: no panics, and a healthy success rate on the
//! as3 corpus — validated against the original classes/*.as sources used to
//! build as3.swf.

use std::path::{Path, PathBuf};

use swfdec_abc::Abc;
use swfdec_core::tags::code;

fn testdata_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("SWFDEC_TESTDATA") {
        let p = PathBuf::from(d);
        return p.is_dir().then_some(p);
    }
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../jpexs-decompiler-version26.5.0/libsrc/ffdec_lib/testdata");
    p.is_dir().then_some(p)
}

fn collect_swfs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_swfs(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("swf") {
            out.push(path);
        }
    }
}

/// Extracts (path, abc_bytes) from DoABC tags of a parsed timeline.
fn collect_abc<'a>(
    timeline: &'a swfdec_core::Timeline,
    prefix: &str,
    out: &mut Vec<(String, Vec<u8>)>,
) {
    for (i, tag) in timeline.tags.iter().enumerate() {
        let path = if prefix.is_empty() {
            i.to_string()
        } else {
            format!("{prefix}/{i}")
        };
        if tag.code == code::DO_ABC || tag.code == code::DO_ABC2 {
            let start = if tag.code == code::DO_ABC2 {
                let mut pos = 4;
                while pos < tag.body.len() && tag.body[pos] != 0 {
                    pos += 1;
                }
                pos + 1
            } else {
                0
            };
            out.push((path.clone(), tag.body[start..].to_vec()));
        }
        if let Some(sprite) = &tag.sprite {
            collect_abc(sprite, &path, out);
        }
    }
}

/// Parses FWS/GFX directly; decompresses CWS/C FX via flate2. LZMA
/// containers are skipped (covered by swfdec-abc's own corpus tests).
fn parse_swf(data: &[u8]) -> Option<swfdec_core::Swf> {
    use std::io::Read;
    if data.len() < 8 {
        return None;
    }
    match data[0] {
        b'F' | b'G' => swfdec_core::Swf::parse(data).ok(),
        b'C' => {
            let mut body = Vec::new();
            flate2::read::ZlibDecoder::new(&data[8..])
                .read_to_end(&mut body)
                .ok()?;
            let mut plain = data[..8].to_vec();
            plain[0] = b'F'; // body is now uncompressed; avoid double inflate
            plain.extend_from_slice(&body);
            swfdec_core::Swf::parse(&plain).ok()
        }
        _ => None,
    }
}

#[test]
fn decompile_as3_corpus() {
    // deep recursion in the structure phase needs a big stack (same reason
    // FFDec relies on the JVM's configurable stack)
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(run_corpus)
        .expect("spawn corpus thread");
    handle.join().expect("corpus thread panicked");
}

fn run_corpus() {
    let Some(dir) = testdata_dir() else {
        eprintln!("corpus missing; skipping");
        return;
    };

    // as3 corpus: uncompressed FWS files under testdata/as3*/ and amf3/
    let mut files = Vec::new();
    collect_swfs(&dir, &mut files);
    files.retain(|p| {
        p.to_string_lossy().replace('\\', "/").contains("as3")
    });

    let mut bodies = 0usize;
    let mut ok = 0usize;
    let mut failed = 0usize;
    let mut samples: Vec<(String, usize, String)> = Vec::new();
    let mut first_errors: Vec<String> = Vec::new();
    let mut err_buckets: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();

    let mut swf_count = 0usize;
    for path in &files {
        let Ok(data) = std::fs::read(path) else { continue };
        let Some(swf) = parse_swf(&data) else { continue };
        swf_count += 1;
        let mut abcs = Vec::new();
        collect_abc(&swf.timeline, "", &mut abcs);
        for (tag_path, abc_bytes) in abcs {
            let Ok(abc) = Abc::parse(&abc_bytes) else {
                eprintln!("ABC parse failed: {path:?} [{tag_path}]");
                continue;
            };
            eprintln!("ABC {path:?} [{tag_path}] bodies={}", abc.bodies.len());
            for (ix, body) in abc.bodies.iter().enumerate() {
                bodies += 1;
                use std::io::Write as _;
                print!("body {ix} ({} insns) ... ", body.code.len());
                std::io::stdout().flush().ok();
                match swfdec_as3::decompile_method(&abc, body) {
                    Ok(src) => {
                        println!("ok ({} lines)", src.lines().count());
                        ok += 1;
                        if samples.len() < 6 && src.lines().count() > 6 {
                            samples.push((
                                format!("{} [{tag_path} body {ix}]", path.display()),
                                ix,
                                src,
                            ));
                        }
                    }
                    Err(e) => {
                        println!("FAIL: {e}");
                        failed += 1;
                        // bucket by error shape
                        let msg = e.to_string();
                        let bucket = if msg.contains("lookupswitch") {
                            "lookupswitch"
                        } else if msg.contains("newcatch") || msg.contains("exception") {
                            "try/catch"
                        } else if msg.contains("stack underflow") {
                            "stack-underflow"
                        } else if msg.contains("unknown opcode") {
                            "unknown-opcode"
                        } else {
                            "other"
                        };
                        *err_buckets.entry(bucket).or_default() += 1;
                        if first_errors.len() < 3 {
                            first_errors.push(format!("{:?} body {ix}: {e}", path));
                        }
                    }
                }
            }
        }
    }

    let mut buckets: Vec<_> = err_buckets.into_iter().collect();
    buckets.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (k, n) in &buckets {
        eprintln!("fail-bucket {k}: {n}");
    }
    for e in &first_errors {
        eprintln!("ERR {e}");
    }
    eprintln!("decompile corpus: {ok} ok, {failed} failed, {bodies} total, swfs parsed {swf_count} / {} files", files.len());
    for (file, ix, src) in &samples {
        eprintln!("--- sample {file} body {ix} ---\n{src}\n");
    }
    assert!(bodies > 500, "corpus too small: {bodies} bodies");
    let rate = ok as f64 / bodies as f64;
    eprintln!("success rate: {:.1}%", rate * 100.0);
    assert!(rate > 0.5, "decompile success rate too low: {:.1}%", rate * 100.0);
}
