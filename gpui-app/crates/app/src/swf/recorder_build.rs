//! Shared builder for `TrovePalParamRecorder.tmod`.
//!
//! Reads vanilla UI SWFs from `<game_dir>/ui/index.tfi` + `archiveN.tfa`
//! (read-only), redirects `flash.external::ExternalInterface` to
//! `trovepal::RecEI`, and writes a single `.tmod` file atomically.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use trovepal_core::game_tfa;
use trovepal_core::tmod::{self, BuildFile, BuildInput};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderBuildSummary {
    pub instrumented: usize,
    pub skipped: usize,
    pub failed: usize,
    pub output_bytes: usize,
}

pub fn write_atomic(dst: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create output dir: {e}"))?;
        }
    }
    let tmp = dst.with_file_name(format!(
        "{}.tmp",
        dst.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("output")
    ));
    fs::write(&tmp, data).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename to {}: {e}", dst.display())
    })
}

pub fn build_recorder_tmod(
    game_dir: &Path,
    out_path: &Path,
    only: Option<&BTreeSet<String>>,
    title: &str,
    author: &str,
    strict: bool,
) -> Result<RecorderBuildSummary, String> {
    let ui_dir = game_dir.join("ui");
    if !ui_dir.join("index.tfi").is_file() {
        return Err(format!("未找到游戏 UI 索引: {}", ui_dir.join("index.tfi").display()));
    }
    let entries = game_tfa::read_tfi(&ui_dir)?;
    let mut files: Vec<BuildFile> = Vec::new();
    let mut instrumented = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    for ent in entries {
        let lower_name = ent.name.to_ascii_lowercase();
        if !lower_name.ends_with(".swf") {
            continue;
        }
        let base = lower_name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&lower_name)
            .to_string();
        let stem = base.strip_suffix(".swf").unwrap_or(&base).to_string();
        if let Some(filter) = only {
            if !filter.contains(&base) && !filter.contains(&stem) && !filter.contains(&lower_name) {
                continue;
            }
        }

        let swf_bytes = match game_tfa::extract_from_tfa(&ui_dir, &ent.name) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                skipped += 1;
                continue;
            }
            Err(e) => {
                failed += 1;
                let msg = format!("extract {}: {e}", ent.name);
                if strict {
                    return Err(msg);
                }
                eprintln!("WARN: {msg}");
                continue;
            }
        };
        match trovepal_swf::recorder::instrument_swf(&swf_bytes, &base) {
            Ok(Some(patched)) => {
                files.push(BuildFile {
                    trove_path: format!("ui/{base}"),
                    data: patched,
                });
                instrumented += 1;
            }
            Ok(None) => {
                skipped += 1;
            }
            Err(e) => {
                failed += 1;
                let msg = format!("instrument {base}: {e}");
                if strict {
                    return Err(msg);
                }
                eprintln!("WARN: {msg}");
            }
        }
    }

    if files.is_empty() {
        return Err("没有可注入录参代理的 SWF 文件".to_string());
    }
    files.sort_by(|a, b| a.trove_path.cmp(&b.trove_path));
    let blob = tmod::build(&BuildInput {
        name: title.to_string(),
        author: author.to_string(),
        game_version: String::new(),
        tags: "UI".to_string(),
        notes: "Records real ExternalInterface parameters to ModCfgs via UIComponent.OnSaveConfig."
            .to_string(),
        preview_path: String::new(),
        files,
    })?;
    write_atomic(out_path, &blob)?;
    Ok(RecorderBuildSummary {
        instrumented,
        skipped,
        failed,
        output_bytes: blob.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_recorder_tmod_rejects_missing_ui_index() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal_rec_missing_ui_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.tmod");
        let err = build_recorder_tmod(&dir, &out, None, "Test", "Test", false).unwrap_err();
        let _ = fs::remove_dir_all(&dir);
        assert!(err.contains("index.tfi"));
    }
}
