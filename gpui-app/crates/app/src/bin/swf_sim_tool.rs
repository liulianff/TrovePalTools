//! Developer CLI for building Trove SWF parameter-recorder `.tmod` packages
//! and converting recorded `%APPDATA%\Trove\ModCfgs\*.cfg` into external
//! `swf-sim-pack.json` packs.

#[path = "../swf/recorder_build.rs"]
mod recorder_build;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use trovepal_core::sim_pack;

fn usage() -> &'static str {
    "Usage:\n\
     \x20 swf-sim-tool build-mod --game-dir <LiveDir> --out <out.tmod> [--only a.swf,b.swf] [--title <Title>] [--author <Author>] [--strict]\n\
     \x20 swf-sim-tool cfg-to-json --cfg <recorder.cfg> --out <swf-sim-pack.json> [--merge <existing.json>] [--anonymize name1,name2]"
}

fn flag_value(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("Missing value for {flag}"))?;
            return Ok(Some(val.clone()));
        }
        i += 1;
    }
    Ok(None)
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn cmd_build_mod(args: &[String]) -> Result<(), String> {
    let game_dir = PathBuf::from(
        flag_value(args, "--game-dir")?.ok_or_else(|| "--game-dir is required".to_string())?,
    );
    let out_path = PathBuf::from(
        flag_value(args, "--out")?.ok_or_else(|| "--out is required".to_string())?,
    );
    let title = flag_value(args, "--title")?
        .unwrap_or_else(|| "TrovePalParamRecorder".to_string());
    let author = flag_value(args, "--author")?.unwrap_or_else(|| "TrovePalTools".to_string());
    let strict = has_flag(args, "--strict");
    let only: Option<BTreeSet<String>> = flag_value(args, "--only")?.map(|list| {
        list.split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    });

    let summary = recorder_build::build_recorder_tmod(
        &game_dir,
        &out_path,
        only.as_ref(),
        &title,
        &author,
        strict,
    )?;
    println!(
        "Built {}: {} SWFs instrumented, {} skipped, {} failed ({} bytes)",
        out_path.display(),
        summary.instrumented,
        summary.skipped,
        summary.failed,
        summary.output_bytes
    );
    Ok(())
}

fn cmd_cfg_to_json(args: &[String]) -> Result<(), String> {
    let cfg_path = PathBuf::from(
        flag_value(args, "--cfg")?.ok_or_else(|| "--cfg is required".to_string())?,
    );
    let out_path = PathBuf::from(
        flag_value(args, "--out")?.ok_or_else(|| "--out is required".to_string())?,
    );
    let merge_path = flag_value(args, "--merge")?.map(PathBuf::from);
    let anonymize: Vec<String> = flag_value(args, "--anonymize")?
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let incoming = sim_pack::parse_recorder_cfg(&cfg_path, &anonymize)?;
    let updated = incoming.scenes.len();
    let base = match merge_path {
        Some(ref p) if p.is_file() => {
            let raw = fs::read_to_string(p).map_err(|e| format!("read merge json: {e}"))?;
            let parsed: sim_pack::SimPack =
                serde_json::from_str(raw.trim_start_matches('\u{feff}'))
                    .map_err(|e| format!("parse merge json: {e}"))?;
            sim_pack::validate_sim_pack(&parsed)?;
            Some(parsed)
        }
        Some(ref p) => {
            return Err(format!("Merge file does not exist: {}", p.display()));
        }
        None => None,
    };
    let merged = sim_pack::merge_sim_packs(base, incoming);
    sim_pack::validate_sim_pack(&merged)?;
    let serialized = serde_json::to_vec_pretty(&merged).map_err(|e| e.to_string())?;
    recorder_build::write_atomic(&out_path, &serialized)?;
    println!(
        "Wrote {}: {} scenes ({} updated/added from {})",
        out_path.display(),
        merged.scenes.len(),
        updated,
        cfg_path.display()
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("build-mod") => cmd_build_mod(&args[1..]),
        Some("cfg-to-json") => cmd_cfg_to_json(&args[1..]),
        _ => Err(usage().to_string()),
    };
    if let Err(e) = res {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
