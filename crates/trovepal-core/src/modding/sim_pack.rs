//! External SWF simulation pack (`swf-sim-pack.json`), Trove `ModCfgs`
//! section parser, and recorder `.cfg` -> JSON converter/anonymizer.
//!
//! All disk and network access stays exclusively in the parent process (or CLI);
//! the AppContainer preview worker only receives validated JSON over stdin.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as J};

/// Maximum accepted external simulation pack payload (16 MiB).
pub const MAX_SIM_PACK_BYTES: usize = 16 << 20;
/// Maximum accepted recorder `.cfg` file size (64 MiB).
pub const MAX_RECORDER_CFG_BYTES: usize = 64 << 20;
/// Maximum replay steps per scene (matches inspector/worker limit).
pub const MAX_STEPS_PER_SCENE: usize = 256;
/// Maximum host return rules per scene.
pub const MAX_HOST_RULES_PER_SCENE: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SimPack {
    pub schema_version: u32,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub scenes: BTreeMap<String, SimScene>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SimScene {
    #[serde(default)]
    pub swf: String,
    #[serde(default)]
    pub captured_at: String,
    #[serde(default)]
    pub steps: Vec<J>,
    #[serde(default)]
    pub host_rules: Vec<J>,
}

impl SimPack {
    pub fn empty(source: &str) -> Self {
        Self {
            schema_version: 1,
            generated_at: crate::config::now_stamp(),
            source: source.to_string(),
            scenes: BTreeMap::new(),
        }
    }
}

pub fn sim_pack_path() -> PathBuf {
    crate::appdata::dir().join("swf-sim-pack.json")
}

pub fn sim_pack_url_path() -> PathBuf {
    crate::appdata::dir().join("swf-sim-pack.url")
}

pub fn load_sim_pack_url() -> String {
    fs::read_to_string(sim_pack_url_path())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn save_sim_pack_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.is_empty()
        && !trimmed.starts_with("https://")
        && !trimmed.starts_with("http://")
    {
        return Err("URL 必须以 http:// 或 https:// 开头".to_string());
    }
    let dir = crate::appdata::ensure().map_err(|e| e.to_string())?;
    fs::write(dir.join("swf-sim-pack.url"), trimmed).map_err(|e| e.to_string())
}

fn valid_scene_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn valid_step(step: &J) -> bool {
    let Some(obj) = step.as_object() else {
        return false;
    };
    if let Some(n) = obj.get("advanceFrames") {
        return obj.len() == 1 && n.as_u64().is_some_and(|v| (1..=120).contains(&v));
    }
    if let Some(name) = obj.get("invoke").and_then(J::as_str) {
        if name.trim().is_empty() || name.len() > 256 {
            return false;
        }
        return match obj.get("args") {
            None => true,
            Some(J::Array(arr)) => arr.len() <= 32,
            Some(_) => false,
        };
    }
    false
}

pub fn validate_sim_pack(pack: &SimPack) -> Result<(), String> {
    if pack.schema_version != 1 {
        return Err(format!("不支持的模拟包版本: {}", pack.schema_version));
    }
    for (key, scene) in &pack.scenes {
        if !valid_scene_key(key) {
            return Err(format!("非法场景键名: {key}"));
        }
        if scene.steps.len() > MAX_STEPS_PER_SCENE {
            return Err(format!(
                "场景 {key} 步骤过多 ({} > {MAX_STEPS_PER_SCENE})",
                scene.steps.len()
            ));
        }
        for (i, step) in scene.steps.iter().enumerate() {
            if !valid_step(step) {
                return Err(format!("场景 {key} 第 #{i} 步格式无效"));
            }
        }
        if scene.host_rules.len() > MAX_HOST_RULES_PER_SCENE {
            return Err(format!(
                "场景 {key} hostRules 过多 ({} > {MAX_HOST_RULES_PER_SCENE})",
                scene.host_rules.len()
            ));
        }
        for (i, rule) in scene.host_rules.iter().enumerate() {
            let valid = rule
                .get("name")
                .and_then(J::as_str)
                .is_some_and(|s| !s.trim().is_empty())
                && rule.get("value").is_some();
            if !valid {
                return Err(format!("场景 {key} hostRules #{i} 缺少 name 或 value"));
            }
        }
    }
    Ok(())
}

pub fn load_installed() -> Result<Option<SimPack>, String> {
    let path = sim_pack_path();
    let md = match fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取模拟包失败: {e}")),
    };
    if md.len() > MAX_SIM_PACK_BYTES as u64 {
        return Err(format!("模拟包超过体积上限 ({} B)", md.len()));
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("读取模拟包失败: {e}"))?;
    let pack: SimPack =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    validate_sim_pack(&pack)?;
    Ok(Some(pack))
}

pub fn install_from_str(raw: &str) -> Result<SimPack, String> {
    if raw.len() > MAX_SIM_PACK_BYTES {
        return Err(format!("模拟包超过体积上限 ({} B)", raw.len()));
    }
    let pack: SimPack =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    validate_sim_pack(&pack)?;
    let serialized = serde_json::to_vec_pretty(&pack).map_err(|e| e.to_string())?;
    if serialized.len() > MAX_SIM_PACK_BYTES {
        return Err("序列化后的模拟包超过体积上限".to_string());
    }
    let dir = crate::appdata::ensure().map_err(|e| e.to_string())?;
    let tmp = dir.join("swf-sim-pack.json.tmp");
    let dst = dir.join("swf-sim-pack.json");
    fs::write(&tmp, &serialized).map_err(|e| format!("写入模拟包失败: {e}"))?;
    fs::rename(&tmp, &dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替换模拟包失败: {e}")
    })?;
    Ok(pack)
}

pub fn install_from_file(path: &Path) -> Result<SimPack, String> {
    let md = fs::metadata(path).map_err(|e| format!("读取模拟包失败: {e}"))?;
    if md.len() > MAX_SIM_PACK_BYTES as u64 {
        return Err(format!("模拟包超过体积上限 ({} B)", md.len()));
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("读取模拟包失败: {e}"))?;
    install_from_str(&raw)
}

pub fn download_and_install(url: &str) -> Result<SimPack, String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("URL 必须以 http:// 或 https:// 开头".to_string());
    }
    let client = crate::network::http::download()?;
    let resp = client
        .get(trimmed)
        .send()
        .map_err(|e| format!("下载模拟包失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载模拟包失败: HTTP {}", resp.status()));
    }
    let mut buf = Vec::new();
    resp.take(MAX_SIM_PACK_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取下载内容失败: {e}"))?;
    if buf.len() > MAX_SIM_PACK_BYTES {
        return Err("远端模拟包超过 16 MiB 上限".to_string());
    }
    let raw = String::from_utf8(buf).map_err(|e| format!("模拟包不是有效 UTF-8: {e}"))?;
    install_from_str(&raw)
}

pub fn remove_installed() -> Result<(), String> {
    let path = sim_pack_path();
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删除模拟包失败: {e}")),
    }
}

/// Read-only parser for a single `[<swf_file_name>]` section of a Trove ModCfg `.cfg` file.
pub fn parse_mod_cfg_section(
    cfg_path: &Path,
    swf_file_name: &str,
    max_bytes: usize,
    max_entries: usize,
    max_val_len: usize,
) -> Result<(Vec<(String, String)>, bool), String> {
    let f = fs::File::open(cfg_path).map_err(|e| format!("读取配置失败: {e}"))?;
    let mut buf = Vec::new();
    f.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取配置失败: {e}"))?;
    let mut truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    let text = String::from_utf8_lossy(&buf);
    let target = swf_file_name.trim().to_ascii_lowercase();
    let mut in_section = false;
    let mut entries = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_section = rest.trim().to_ascii_lowercase() == target;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        if entries.len() >= max_entries {
            truncated = true;
            break;
        }
        let mut val = v.strip_prefix(' ').unwrap_or(v).to_string();
        if val.len() > max_val_len {
            let mut end = max_val_len;
            while end > 0 && !val.is_char_boundary(end) {
                end -= 1;
            }
            val.truncate(end);
            truncated = true;
        }
        entries.push((key.to_string(), val));
    }
    Ok((entries, truncated))
}

/// Locate and read `%APPDATA%\Trove\ModCfgs\<tmod_base>.cfg` (read-only).
/// Respects `TROVEPAL_MOD_CFGS_DIR` override for isolated tests.
pub fn load_tmod_cfg_for_swf(
    tmod_base: &str,
    swf_file_name: &str,
) -> Option<(Vec<(String, String)>, bool)> {
    if !crate::modconfig::valid_cfg_base_name(tmod_base) {
        return None;
    }
    let dir = std::env::var_os("TROVEPAL_MOD_CFGS_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(crate::game::mod_cfgs_dir)?;
    let cfg_path = dir.join(format!("{tmod_base}.cfg"));
    if !cfg_path.is_file() {
        return None;
    }
    parse_mod_cfg_section(&cfg_path, swf_file_name, 1024 * 1024, 128, 8192).ok()
}

fn parse_all_cfg_sections(cfg_path: &Path) -> Result<BTreeMap<String, Vec<(String, String)>>, String> {
    let md = fs::metadata(cfg_path).map_err(|e| format!("读取录参配置失败: {e}"))?;
    if md.len() > MAX_RECORDER_CFG_BYTES as u64 {
        return Err(format!("录参配置超过上限 ({} B)", md.len()));
    }
    let raw = fs::read(cfg_path).map_err(|e| format!("读取录参配置失败: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let mut sections: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut current: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            current = Some(rest.trim().to_ascii_lowercase());
            sections.entry(current.clone().unwrap()).or_default();
            continue;
        }
        let Some(ref sec) = current else {
            continue;
        };
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let val = v.strip_prefix(' ').unwrap_or(v);
        sections
            .entry(sec.clone())
            .or_default()
            .push((key.to_string(), val.to_string()));
    }
    Ok(sections)
}

fn replace_case_insensitive(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return input.to_string();
    }
    let lower_in = input.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(rel) = lower_in[pos..].find(&lower_needle) {
        let hit = pos + rel;
        // Only slice when ASCII byte boundaries align with original string.
        if input.is_char_boundary(hit) && input.is_char_boundary(hit + lower_needle.len()) {
            out.push_str(&input[pos..hit]);
            out.push_str(replacement);
            pos = hit + lower_needle.len();
        } else {
            return input.replace(needle, replacement);
        }
    }
    out.push_str(&input[pos..]);
    out
}

fn anonymize_json(value: &mut J, names: &[String]) {
    match value {
        J::String(s) => {
            let mut updated = s.clone();
            for (idx, name) in names.iter().enumerate() {
                if name.trim().is_empty() {
                    continue;
                }
                let repl = if idx == 0 {
                    "Player".to_string()
                } else {
                    format!("Player{}", idx + 1)
                };
                updated = replace_case_insensitive(&updated, name.trim(), &repl);
            }
            *s = updated;
        }
        J::Array(arr) => {
            for item in arr {
                anonymize_json(item, names);
            }
        }
        J::Object(map) => {
            for val in map.values_mut() {
                anonymize_json(val, names);
            }
        }
        _ => {}
    }
}

/// Convert a `TrovePalParamRecorder.cfg` into a validated external `SimPack`.
pub fn parse_recorder_cfg(cfg_path: &Path, anonymize_names: &[String]) -> Result<SimPack, String> {
    let sections = parse_all_cfg_sections(cfg_path)?;
    let now = crate::config::now_stamp();
    let mut pack = SimPack {
        schema_version: 1,
        generated_at: now.clone(),
        source: cfg_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("recorder.cfg")
            .to_string(),
        scenes: BTreeMap::new(),
    };

    for (section_name, entries) in sections {
        let stem = section_name
            .strip_suffix(".swf")
            .unwrap_or(&section_name)
            .trim()
            .to_ascii_lowercase();
        if !valid_scene_key(&stem) {
            continue;
        }
        let mut chunks: Vec<(u64, &str)> = entries
            .iter()
            .filter_map(|(k, v)| {
                let num = k.strip_prefix("c_")?.parse::<u64>().ok()?;
                Some((num, v.as_str()))
            })
            .collect();
        chunks.sort_by_key(|(n, _)| *n);

        let mut steps = vec![json!({"advanceFrames": 5})];
        let mut host_rules = Vec::new();
        let mut seen_host: BTreeSet<String> = BTreeSet::new();
        let mut last_cb_sig = String::new();
        let mut saw_invoke = false;

        for (_, payload) in chunks {
            let Ok(events) = serde_json::from_str::<Vec<J>>(payload) else {
                continue;
            };
            for ev in events {
                match ev["t"].as_str().unwrap_or("") {
                    "cb" => {
                        let Some(fn_name) = ev["fn"].as_str() else {
                            continue;
                        };
                        if fn_name.is_empty() || fn_name == "UIComponent.onStageResized" {
                            continue;
                        }
                        if steps.len() >= MAX_STEPS_PER_SCENE {
                            continue;
                        }
                        let args = ev.get("a").and_then(J::as_array).cloned().unwrap_or_default();
                        if args.len() > 32 {
                            continue;
                        }
                        let sig = format!("{fn_name}|{}", J::Array(args.clone()));
                        if sig == last_cb_sig {
                            continue;
                        }
                        last_cb_sig = sig;
                        let mut step = json!({"invoke": fn_name, "args": args});
                        if !anonymize_names.is_empty() {
                            anonymize_json(&mut step, anonymize_names);
                        }
                        steps.push(step);
                        saw_invoke = true;
                    }
                    "h" => {
                        let Some(fn_name) = ev["fn"].as_str() else {
                            continue;
                        };
                        if fn_name.is_empty() || fn_name == "UIComponent.OnSaveConfig" {
                            continue;
                        }
                        let Some(ret) = ev.get("r").cloned() else {
                            continue;
                        };
                        let args_key = ev.get("a").map(J::to_string).unwrap_or_default();
                        let dedup = format!("{fn_name}|{args_key}");
                        if !seen_host.insert(dedup) || host_rules.len() >= MAX_HOST_RULES_PER_SCENE {
                            continue;
                        }
                        let mut rule = json!({"name": fn_name, "value": ret});
                        if !anonymize_names.is_empty() {
                            anonymize_json(&mut rule, anonymize_names);
                        }
                        host_rules.push(rule);
                    }
                    _ => {}
                }
            }
        }

        if saw_invoke || !host_rules.is_empty() {
            pack.scenes.insert(
                stem,
                SimScene {
                    swf: section_name,
                    captured_at: now.clone(),
                    steps: if saw_invoke { steps } else { Vec::new() },
                    host_rules,
                },
            );
        }
    }

    validate_sim_pack(&pack)?;
    Ok(pack)
}

/// Apply case-insensitive player-name anonymization across all scenes in place.
pub fn anonymize_sim_pack(pack: &mut SimPack, names: &[String]) {
    if names.is_empty() {
        return;
    }
    for scene in pack.scenes.values_mut() {
        for step in &mut scene.steps {
            anonymize_json(step, names);
        }
        for rule in &mut scene.host_rules {
            anonymize_json(rule, names);
        }
    }
}

/// Incrementally merge `incoming` scenes into `base` (incoming wins per scene key).
pub fn merge_sim_packs(base: Option<SimPack>, incoming: SimPack) -> SimPack {
    let mut merged = base.unwrap_or_else(|| SimPack::empty(&incoming.source));
    merged.schema_version = 1;
    merged.generated_at = crate::config::now_stamp();
    if merged.source.is_empty() {
        merged.source = incoming.source;
    }
    for (k, v) in incoming.scenes {
        merged.scenes.insert(k, v);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn test_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "trovepal_sim_pack_{tag}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_mod_cfg_section_case_insensitive_with_empty_values_and_equals() {
        let dir = test_dir("modcfg");
        let cfg = dir.join("Test.cfg");
        fs::write(
            &cfg,
            "[Other.swf]\na = 1\n[MessageDialog.SWF]\nlist = foo=bar=baz\nempty = \ncolor = #FFF\n",
        )
        .unwrap();
        let (entries, truncated) =
            parse_mod_cfg_section(&cfg, "messagedialog.swf", 4096, 16, 128).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(!truncated);
        assert_eq!(
            entries,
            vec![
                ("list".to_string(), "foo=bar=baz".to_string()),
                ("empty".to_string(), "".to_string()),
                ("color".to_string(), "#FFF".to_string()),
            ]
        );
    }

    #[test]
    fn converts_recorder_cfg_sorts_chunks_dedups_and_anonymizes() {
        let dir = test_dir("reccfg");
        let cfg = dir.join("TrovePalParamRecorder.cfg");
        let content = concat!(
            "[leaderboard.swf]\n",
            "_meta = {\"v\":1,\"swf\":\"leaderboard.swf\"}\n",
            "c_10 = [{\"t\":\"cb\",\"fn\":\"addLeaderboard\",\"a\":[1,2,\"LiuLianF\"]}]\n",
            "c_2 = [{\"t\":\"cb\",\"fn\":\"addCategory\",\"a\":[1,\"Delves\"]},{\"t\":\"cb\",\"fn\":\"addCategory\",\"a\":[1,\"Delves\"]},{\"t\":\"cb\",\"fn\":\"UIComponent.onStageResized\",\"a\":[100,100]}]\n",
            "c_0 = [{\"t\":\"h\",\"fn\":\"GetLocale\",\"a\":[],\"r\":\"zh-cn\"}]\n",
        );
        fs::write(&cfg, content).unwrap();

        let pack = parse_recorder_cfg(&cfg, &["liulianf".to_string()]).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(pack.schema_version, 1);
        let scene = pack.scenes.get("leaderboard").unwrap();
        assert_eq!(scene.swf, "leaderboard.swf");
        // advanceFrames(5) + addCategory + addLeaderboard (resized skipped, dup collapsed)
        assert_eq!(scene.steps.len(), 3);
        assert_eq!(scene.steps[0]["advanceFrames"], 5);
        assert_eq!(scene.steps[1]["invoke"], "addCategory");
        assert_eq!(scene.steps[2]["invoke"], "addLeaderboard");
        assert_eq!(scene.steps[2]["args"][2], "Player");
        assert_eq!(scene.host_rules.len(), 1);
        assert_eq!(scene.host_rules[0]["name"], "GetLocale");
        assert_eq!(scene.host_rules[0]["value"], "zh-cn");
    }

    #[test]
    fn merge_sim_packs_preserves_existing_and_overwrites_updated() {
        let a = SimPack {
            schema_version: 1,
            generated_at: "t1".into(),
            source: "a".into(),
            scenes: BTreeMap::from([(
                "gems".into(),
                SimScene {
                    swf: "gems.swf".into(),
                    captured_at: "t1".into(),
                    steps: vec![json!({"invoke": "old", "args": []})],
                    host_rules: vec![],
                },
            )]),
        };
        let b = SimPack {
            schema_version: 1,
            generated_at: "t2".into(),
            source: "b".into(),
            scenes: BTreeMap::from([(
                "inventory".into(),
                SimScene {
                    swf: "inventory.swf".into(),
                    captured_at: "t2".into(),
                    steps: vec![json!({"invoke": "setSlot", "args": [0]})],
                    host_rules: vec![],
                },
            )]),
        };
        let merged = merge_sim_packs(Some(a), b);
        assert!(merged.scenes.contains_key("gems"));
        assert!(merged.scenes.contains_key("inventory"));
    }

    #[test]
    fn validate_sim_pack_rejects_bad_schema_and_steps() {
        let mut bad = SimPack::empty("test");
        bad.schema_version = 2;
        assert!(validate_sim_pack(&bad).is_err());

        let mut bad_step = SimPack::empty("test");
        bad_step.scenes.insert(
            "gems".into(),
            SimScene {
                swf: "gems.swf".into(),
                captured_at: String::new(),
                steps: vec![json!({"bad": 1})],
                host_rules: vec![],
            },
        );
        assert!(validate_sim_pack(&bad_step).is_err());
    }
}
