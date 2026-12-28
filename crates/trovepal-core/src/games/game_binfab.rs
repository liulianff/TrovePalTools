//! binfab(Trove 的二进制键值容器)读写器。
//!
//! 布局(与 TroveWeb 后端 BinFabParser / BinFabWriter 及 BinFabEditor.cs 一致):
//! `3E AE | varint 条目数 | 00 | 每条: varint ((i<<4)|4) | 08 | varint 键长 | 键 |
//! 18 | varint 值长 | 值 | BE 03 08 00 08 1E | 文件尾 08 1E`

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::config::eq_fold;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinFabEntry {
    pub key: String,
    pub value: String,
}

/// binfab 解包到 JSON 的汇总结果。
#[derive(Debug, Clone, Default)]
pub struct BinFabUnpackSummary {
    pub files: usize,
    pub entries: usize,
    pub output_path: String,
}

/// JSON 打包回 binfab 的汇总结果。
#[derive(Debug, Clone, Default)]
pub struct BinFabPackSummary {
    pub files: usize,
    pub entries: usize,
}

/// 单个已解析的语言文件及其条目。
#[derive(Debug, Clone)]
pub struct ParsedLangFile {
    pub name: String,
    pub entries: Vec<BinFabEntry>,
}

/// 从 TFA 目录、binfab 目录或单个 `.binfab` 文件直接加载到内存的语言内容。
#[derive(Debug, Clone)]
pub struct LoadedLanguage {
    pub source_kind: &'static str,
    pub files: Vec<ParsedLangFile>,
    pub total_entries: usize,
    pub warnings: Vec<String>,
}

/// 直接从 `.binfab` 文件、`.binfab` 目录或包含 `index.tfi` 的 TFA 语言目录加载全部键值条目。
pub fn load_language_source(path: &Path) -> Result<LoadedLanguage, String> {
    let (source_kind, raw_files): (&'static str, Vec<(String, Vec<u8>)>) = if path.is_file() {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let data = fs::read(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        ("binfab", vec![(name, data)])
    } else if path.is_dir() {
        if path.join("index.tfi").is_file() {
            let list = crate::game_tfa::read_all_from_tfa(path, ".binfab")?;
            ("tfa", list)
        } else {
            let rd = fs::read_dir(path).map_err(|e| format!("读取目录失败: {e}"))?;
            let mut list = Vec::new();
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("binfab"))
                        .unwrap_or(false)
                {
                    let name = p
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let data = fs::read(&p)
                        .map_err(|e| format!("读取 {} 失败: {e}", p.display()))?;
                    list.push((name, data));
                }
            }
            list.sort_by(|a, b| a.0.cmp(&b.0));
            ("binfab", list)
        }
    } else {
        return Err(format!("路径不存在: {}", path.display()));
    };

    if raw_files.is_empty() {
        return Err("未找到任何 .binfab 语言文件".to_string());
    }

    let mut files = Vec::new();
    let mut total_entries = 0usize;
    let mut warnings = Vec::new();
    for (name, data) in raw_files {
        match parse_binfab(&data) {
            Ok(entries) => {
                total_entries += entries.len();
                files.push(ParsedLangFile { name, entries });
            }
            Err(e) => {
                warnings.push(format!("{name}: {e}"));
            }
        }
    }
    if files.is_empty() {
        return Err(format!(
            "未能解析任何语言文件{}",
            warnings
                .first()
                .map(|w| format!("（{w}）"))
                .unwrap_or_default()
        ));
    }
    Ok(LoadedLanguage {
        source_kind,
        files,
        total_entries,
        warnings,
    })
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn byte(&mut self) -> Option<u8> {
        if self.pos >= self.data.len() {
            return None;
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Some(b)
    }

    fn varint(&mut self) -> Option<i64> {
        let mut result: i64 = 0;
        let mut shift = 0u32;
        loop {
            let b = self.byte()?;
            result |= ((b & 0x7F) as i64) << shift;
            if b & 0x80 == 0 {
                return Some(result);
            }
            shift += 7;
            if shift > 63 {
                return None;
            }
        }
    }

    fn str_of(&mut self, n: usize) -> Option<String> {
        if self.pos + n > self.data.len() {
            return None;
        }
        let s = String::from_utf8_lossy(&self.data[self.pos..self.pos + n]).to_string();
        self.pos += n;
        Some(s)
    }

    fn expect(&mut self, expected: &[u8]) -> bool {
        if self.pos + expected.len() > self.data.len() {
            return false;
        }
        if &self.data[self.pos..self.pos + expected.len()] != expected {
            return false;
        }
        self.pos += expected.len();
        true
    }
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut b = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            b |= 0x80;
        }
        out.push(b);
        if value == 0 {
            break;
        }
    }
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    write_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// 解析 binfab 键值表
pub fn parse_binfab(data: &[u8]) -> Result<Vec<BinFabEntry>, String> {
    let mut c = Cursor { data, pos: 0 };
    if c.byte() != Some(0x3E) || c.byte() != Some(0xAE) {
        return Err("binfab 文件头无效".to_string());
    }
    let total = c.varint().ok_or("binfab 条目数无效")?;
    if !(0..=1_000_000).contains(&total) {
        return Err("binfab 条目数无效".to_string());
    }
    if c.byte().is_none() {
        return Err("binfab 截断".to_string());
    }
    let end_marker = [0xBE, 0x03, 0x08, 0x00, 0x08, 0x1E];
    let mut out = Vec::with_capacity(total as usize);
    for _ in 0..total {
        c.varint().ok_or("binfab 序号无效")?;
        if c.byte() != Some(0x08) {
            return Err("binfab 键标记无效".to_string());
        }
        let key_len = c.varint().ok_or("binfab 键长无效")?;
        if key_len < 0 {
            return Err("binfab 键长无效".to_string());
        }
        let key = c.str_of(key_len as usize).ok_or("binfab 字符串越界")?;
        if c.byte() != Some(0x18) {
            return Err("binfab 值标记无效".to_string());
        }
        let val_len = c.varint().ok_or("binfab 值长无效")?;
        if val_len < 0 {
            return Err("binfab 值长无效".to_string());
        }
        let value = c.str_of(val_len as usize).ok_or("binfab 字符串越界")?;
        if !c.expect(&end_marker) {
            return Err("binfab 条目尾部无效".to_string());
        }
        out.push(BinFabEntry { key, value });
    }
    Ok(out)
}

/// 将条目序列编码为 binfab 二进制（与 BinFabWriter.Generate 完全一致）。
pub fn encode_binfab(entries: &[BinFabEntry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * 32 + 16);
    out.push(0x3E);
    out.push(0xAE);
    write_varint(&mut out, entries.len() as u64);
    out.push(0x00);

    let end_marker = [0xBE, 0x03, 0x08, 0x00, 0x08, 0x1E];
    for (i, item) in entries.iter().enumerate() {
        write_varint(&mut out, ((i as u64) << 4) | 4);
        out.push(0x08);
        write_str(&mut out, &item.key);
        out.push(0x18);
        write_str(&mut out, &item.value);
        out.extend_from_slice(&end_marker);
    }
    out.extend_from_slice(&[0x08, 0x1E]);
    out
}

/// 将单个 `.binfab` 文件或包含 `.binfab` 的目录解包为 JSON。
/// 输出格式与 `BinFabEditor.ExportToJson` 一致：`{ "<文件名>.binfab": { "<key>": "<value>" } }`。
/// 若 `output_path` 是目录，则写入 `<output_path>/<name>.json`；否则直接写入该文件。
pub fn unpack_binfab_to_json(source_path: &Path, output_path: &Path) -> Result<BinFabUnpackSummary, String> {
    let mut targets = Vec::new();
    if source_path.is_file() {
        targets.push(source_path.to_path_buf());
    } else if source_path.is_dir() {
        let rd = fs::read_dir(source_path).map_err(|e| format!("读取目录失败: {e}"))?;
        for ent in rd {
            let ent = ent.map_err(|e| e.to_string())?;
            let p = ent.path();
            if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("binfab"))
                    .unwrap_or(false)
            {
                targets.push(p);
            }
        }
        targets.sort();
    } else {
        return Err(format!("源路径不存在: {}", source_path.display()));
    }

    if targets.is_empty() {
        return Err("未找到任何 .binfab 文件".to_string());
    }

    let mut result: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut total_entries = 0usize;
    for path in &targets {
        let data = fs::read(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        let entries = parse_binfab(&data)
            .map_err(|e| format!("解析 {} 失败: {e}", path.display()))?;
        let file_name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let mut map = BTreeMap::new();
        for item in entries {
            map.insert(item.key, item.value);
            total_entries += 1;
        }
        result.insert(file_name, map);
    }

    let out_file = if output_path.is_dir()
        || output_path
            .extension()
            .map(|e| !e.eq_ignore_ascii_case("json"))
            .unwrap_or(true)
    {
        fs::create_dir_all(output_path).map_err(|e| format!("创建输出目录失败: {e}"))?;
        let stem = source_path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let name = if stem.is_empty() {
            "binfab_export.json".to_string()
        } else {
            format!("{stem}.json")
        };
        output_path.join(name)
    } else {
        if let Some(parent) = output_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败: {e}"))?;
            }
        }
        output_path.to_path_buf()
    };

    let json = serde_json::to_string_pretty(&result)
        .map_err(|e| format!("序列化 JSON 失败: {e}"))?;
    fs::write(&out_file, json).map_err(|e| format!("写入 {} 失败: {e}", out_file.display()))?;

    Ok(BinFabUnpackSummary {
        files: result.len(),
        entries: total_entries,
        output_path: out_file.to_string_lossy().to_string(),
    })
}

/// 将 JSON 打包为 `.binfab` 文件输出到 `output_dir`。
/// 支持两种 JSON 结构：
/// 1. 标准导出结构：`{ "foo.binfab": { "key": "value" } }`
/// 2. 对比导出结构：`{ "foo.binfab": { "key": { "Chinese": "...", "English": "..." } } }`
pub fn pack_json_to_binfab(json_path: &Path, output_dir: &Path) -> Result<BinFabPackSummary, String> {
    if !json_path.is_file() {
        return Err(format!("JSON 文件不存在: {}", json_path.display()));
    }
    let text = fs::read_to_string(json_path).map_err(|e| format!("读取 JSON 失败: {e}"))?;
    let root: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("解析 JSON 失败: {e}"))?;
    let Some(root_obj) = root.as_object() else {
        return Err("JSON 顶层必须是对象".to_string());
    };

    fs::create_dir_all(output_dir).map_err(|e| format!("创建输出目录失败: {e}"))?;
    let mut summary = BinFabPackSummary::default();

    for (raw_name, val) in root_obj {
        let Some(entries_obj) = val.as_object() else {
            return Err(format!("文件项 {raw_name} 必须是键值对象"));
        };
        let mut entries = Vec::with_capacity(entries_obj.len());
        for (k, v) in entries_obj {
            let text_val = if let Some(s) = v.as_str() {
                s.to_string()
            } else if let Some(obj) = v.as_object() {
                // 兼容 CompareLanguageFolders 输出格式
                if let Some(zh) = obj.get("Chinese").and_then(|x| x.as_str()) {
                    zh.to_string()
                } else if let Some(en) = obj.get("English").and_then(|x| x.as_str()) {
                    en.to_string()
                } else {
                    continue;
                }
            } else {
                continue;
            };
            entries.push(BinFabEntry {
                key: k.clone(),
                value: text_val,
            });
        }
        let file_name = if raw_name.to_ascii_lowercase().ends_with(".binfab") {
            raw_name.clone()
        } else {
            format!("{raw_name}.binfab")
        };
        // 防止 JSON 键名携带路径穿越
        let safe_name = Path::new(&file_name)
            .file_name()
            .ok_or_else(|| format!("非法文件名: {raw_name}"))?;
        let out_path = output_dir.join(safe_name);
        let bytes = encode_binfab(&entries);
        fs::write(&out_path, bytes)
            .map_err(|e| format!("写入 {} 失败: {e}", out_path.display()))?;
        summary.files += 1;
        summary.entries += entries.len();
    }

    if summary.files == 0 {
        return Err("JSON 中没有可打包的文件项".to_string());
    }
    Ok(summary)
}

/// 从 `langid.binfab` 中取 `$LanguageName`(保留原始值,包括补丁版本后缀)
pub fn language_name_from_lang_id(data: &[u8]) -> String {
    let entries = match parse_binfab(data) {
        Ok(e) => e,
        Err(_) => return String::new(),
    };
    for e in entries {
        if eq_fold(&e.key, "$LanguageName") || eq_fold(&e.key, "LanguageName") {
            return e.value.trim().to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binfab_roundtrip() {
        let entries = vec![
            BinFabEntry {
                key: "$LanguageName".into(),
                value: "简体中文".into(),
            },
            BinFabEntry {
                key: "$Hello".into(),
                value: "你好，Trove!".into(),
            },
        ];
        let encoded = encode_binfab(&entries);
        let decoded = parse_binfab(&encoded).expect("decode");
        assert_eq!(decoded, entries);
    }

    #[test]
    fn binfab_json_roundtrip() {
        let dir = std::env::temp_dir().join(format!("trovepal-binfab-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src_dir = dir.join("src");
        let out_dir = dir.join("out");
        fs::create_dir_all(&src_dir).unwrap();

        let entries = vec![BinFabEntry {
            key: "$Title".into(),
            value: "宝藏世界".into(),
        }];
        fs::write(src_dir.join("test.binfab"), encode_binfab(&entries)).unwrap();

        let json_out = dir.join("export.json");
        let unpack = unpack_binfab_to_json(&src_dir, &json_out).expect("unpack");
        assert_eq!(unpack.files, 1);
        assert_eq!(unpack.entries, 1);

        let pack = pack_json_to_binfab(&json_out, &out_dir).expect("pack");
        assert_eq!(pack.files, 1);
        assert_eq!(pack.entries, 1);

        let got = parse_binfab(&fs::read(out_dir.join("test.binfab")).unwrap()).unwrap();
        assert_eq!(got, entries);
        let _ = fs::remove_dir_all(&dir);
    }
}
