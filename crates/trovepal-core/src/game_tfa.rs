//! `index.tfi` / `archiveN.tfa` 读取器(格式与 web 后端 TfaPacker 一致):
//!
//! - `index.tfi`:逐条记录「LEB128 长度 + 文件名 + LEB128(分片号/偏移/大小/哈希)」直到 EOF
//! - `archiveN.tfa`:整档为单个 zlib 流,解压后是档内文件按名字典序的原始字节拼接
//!
//! 用途:从已安装的语言包中取出 `font.binfab`,读 `$Font_OverrideName` 声明的字体路径。

use std::fs;
use std::io::Read;
use std::path::Path;

pub struct TfiEntry {
    pub name: String,
    pub archive_index: i64,
    pub offset: usize,
    pub size: usize,
}

/// 解析 `index.tfi`;格式异常返回错误(调用方回退默认路径)。
fn read_tfi(lang_dir: &Path) -> Result<Vec<TfiEntry>, String> {
    let data = fs::read(lang_dir.join("index.tfi")).map_err(|e| e.to_string())?;
    let mut pos = 0usize;
    let leb = |pos: &mut usize| -> Option<i64> {
        let mut result: i64 = 0;
        let mut shift = 0u32;
        loop {
            if *pos >= data.len() || shift > 28 {
                return None;
            }
            let b = data[*pos];
            *pos += 1;
            result |= ((b & 0x7F) as i64) << shift;
            if b & 0x80 == 0 {
                return Some(result);
            }
            shift += 7;
        }
    };

    let mut out = Vec::new();
    while pos < data.len() {
        let name_len = match leb(&mut pos) {
            Some(n) if n > 0 && n <= 4096 => n as usize,
            _ => return Err("index.tfi 记录越界".to_string()),
        };
        if pos + name_len > data.len() {
            return Err("index.tfi 记录越界".to_string());
        }
        let name = String::from_utf8_lossy(&data[pos..pos + name_len]).to_string();
        pos += name_len;
        let ai = leb(&mut pos).ok_or("index.tfi 记录不完整")?;
        let off = leb(&mut pos).ok_or("index.tfi 记录不完整")?;
        let size = leb(&mut pos).ok_or("index.tfi 记录不完整")?;
        let _hash = leb(&mut pos).ok_or("index.tfi 记录不完整")?;
        if ai < 0 || off < 0 || size < 0 {
            return Err("index.tfi 记录字段异常".to_string());
        }
        out.push(TfiEntry {
            name,
            archive_index: ai,
            offset: off as usize,
            size: size as usize,
        });
    }
    if out.is_empty() {
        return Err("index.tfi 无记录".to_string());
    }
    Ok(out)
}

/// 从语言目录的 tfa 分片中提取指定文件。
/// 找不到该文件名返回 `Ok(None)`;索引/档案损坏返回错误。
pub fn extract_from_tfa(lang_dir: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
    let entries = read_tfi(lang_dir)?;
    let ent = match entries.iter().find(|e| e.name == name) {
        Some(e) => e,
        None => return Ok(None),
    };
    let path = lang_dir.join(format!("archive{}.tfa", ent.archive_index));
    let raw_file = fs::read(&path).map_err(|e| e.to_string())?;
    // 部分语言包(实测 en)的 zlib 流尾部会报 unexpected EOF,但目标文件所在区间已完整解出;
    // 只要目标范围在已解压数据内就继续使用。
    let mut decoder = flate2::read::ZlibDecoder::new(raw_file.as_slice());
    let mut raw = Vec::new();
    let read_err = decoder.read_to_end(&mut raw).err();

    if ent.offset + ent.size > raw.len() {
        return match read_err {
            Some(e) => Err(e.to_string()),
            None => Err(format!("tfa 内偏移越界: {name}")),
        };
    }
    Ok(Some(raw[ent.offset..ent.offset + ent.size].to_vec()))
}

/// 从 `font.binfab` 字节中提取 `$Font_OverrideName` 的值(相对路径)。
///
/// 不做 binfab 通用解析(schema 驱动递归易失步),只做定位扫描:键名之后 0..4 字节内
/// 寻找「单字节长度 + 可打印 ASCII 路径」模式(实测布局:键名 0x18 标记 0x1d 长度 路径)。
pub fn font_override_name(data: &[u8]) -> String {
    let key = b"Font_OverrideName";
    let start = match find_subslice(data, key) {
        Some(i) => i,
        None => return String::new(),
    };
    let end = start + key.len();
    for skip in 0..=4usize {
        let idx = end + skip;
        if idx + 1 > data.len() {
            break;
        }
        let n = data[idx] as usize;
        if n < 4 || n > 512 || idx + 1 + n > data.len() {
            continue;
        }
        let v = &data[idx + 1..idx + 1 + n];
        if !is_path_like(v) {
            continue;
        }
        return String::from_utf8_lossy(v).to_string();
    }
    String::new()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn is_path_like(v: &[u8]) -> bool {
    if v.is_empty() {
        return false;
    }
    let mut has_slash = false;
    for &b in v {
        if !(0x20..=0x7E).contains(&b) {
            return false;
        }
        if b == b'/' || b == b'\\' {
            has_slash = true;
        }
    }
    has_slash
}

/// 把声明的相对路径安全地落到游戏目录内的绝对路径;非法(绝对/越界)返回空串。
pub fn resolve_declared_font_path(game_dir: &str, declared: &str) -> String {
    let rel = declared.replace('\\', "/");
    if rel.is_empty() || rel.contains("..") {
        return String::new();
    }
    let p = Path::new(game_dir).join(&rel);
    let base = Path::new(game_dir);
    // 规范化后必须仍在游戏目录内
    let norm = normalize_path(&p);
    let norm_base = normalize_path(base);
    let norm_s = norm.to_string_lossy().replace('/', "\\").to_lowercase();
    let base_s = format!(
        "{}\\",
        norm_base
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase()
    );
    if !norm_s.starts_with(&base_s) {
        return String::new();
    }
    p.to_string_lossy().to_string()
}

/// 纯文本路径规范化(不碰文件系统):消解 `.` 与 `..`
fn normalize_path(p: &Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for comp in p.components() {
        use std::path::Component;
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}
