//! Corpus test: every `.swf` under the FFDec testdata directory must
//! round-trip byte-exactly at the uncompressed body level, and files saved
//! with their original compression must decompress back to the same body.
//!
//! The corpus lives beside this project; override with SWFDEC_TESTDATA.
//! Missing corpus ⇒ the test skips (CI without the sibling checkout).

use std::fs;
use std::path::{Path, PathBuf};

use swfdec_core::{container, Compression, Swf};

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
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_swfs(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("swf") {
            out.push(path);
        }
    }
}

#[test]
fn roundtrip_corpus() {
    let Some(dir) = testdata_dir() else {
        eprintln!("testdata corpus not found; skipping corpus test");
        return;
    };

    let mut files = Vec::new();
    collect_swfs(&dir, &mut files);
    files.sort();
    assert!(
        files.len() > 100,
        "expected a real corpus, found {} files under {}",
        files.len(),
        dir.display()
    );

    let (mut passed, mut skipped, mut failed): (usize, usize, Vec<(PathBuf, String)>) =
        (0, 0, Vec::new());

    for path in &files {
        let data = match fs::read(path) {
            Ok(d) => d,
            Err(e) => {
                failed.push((path.clone(), format!("read: {e}")));
                continue;
            }
        };

        let swf = match Swf::parse_owned(data.clone()) {
            Ok(s) => s,
            Err(swfdec_core::Error::HarmanEncrypted { .. }) => {
                skipped += 1;
                continue;
            }
            // The corpus contains intentionally obfuscated/corrupt fixtures
            // (e.g. as3_loader/inside_xored.swf) that are not valid SWFs.
            Err(swfdec_core::Error::BadSignature { .. }) => {
                skipped += 1;
                continue;
            }
            Err(e) => {
                failed.push((path.clone(), format!("parse: {e}")));
                continue;
            }
        };

        // 1) serialize the unmodified movie → must equal the decoded body
        let body = swf.serialize_body();
        if body != swf.original_body {
            let pos = body
                .iter()
                .zip(swf.original_body.iter())
                .position(|(a, b)| a != b)
                .unwrap_or(body.len().min(swf.original_body.len()));
            failed.push((
                path.clone(),
                format!(
                    "body mismatch at byte {pos}: got {:02x?} want {:02x?} (len {} vs {})",
                    &body[pos..(pos + 8).min(body.len())],
                    &swf.original_body[pos..(pos + 8).min(swf.original_body.len())],
                    body.len(),
                    swf.original_body.len()
                ),
            ));
            continue;
        }

        // 2) save with the original compression
        match swf.save(swf.header.compression) {
            Ok(saved) => {
                if swf.header.compression == Compression::None {
                    if saved != data {
                        failed.push((path.clone(), "uncompressed save differs".into()));
                        continue;
                    }
                } else {
                    match container::decode(&saved) {
                        Ok(re) if re.body == swf.original_body => {}
                        Ok(re) => {
                            failed.push((
                                path.clone(),
                                format!(
                                    "re-save body mismatch: {} vs {} bytes",
                                    re.body.len(),
                                    swf.original_body.len()
                                ),
                            ));
                            continue;
                        }
                        Err(e) => {
                            failed.push((path.clone(), format!("re-save decode: {e}")));
                            continue;
                        }
                    }
                }
            }
            Err(e) => {
                failed.push((path.clone(), format!("save: {e}")));
                continue;
            }
        }

        passed += 1;
    }

    eprintln!(
        "corpus round-trip: {} passed, {} skipped (harman), {} failed, {} total",
        passed,
        skipped,
        failed.len(),
        files.len()
    );
    for (path, why) in failed.iter().take(20) {
        eprintln!("  FAIL {}: {}", path.display(), why);
    }
    assert!(
        failed.is_empty(),
        "{} corpus file(s) failed round-trip",
        failed.len()
    );
}
