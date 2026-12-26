//! 游戏字体:内置清单(下载 + SHA-256 校验)、本地库扫描、启用/删除,
//! 以及按 `font.binfab` 的 `$Font_OverrideName` 声明解析游戏真实读取的字体路径。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::game_tfa::{extract_from_tfa, font_override_name, resolve_declared_font_path};
use crate::game_ttfname::ttf_family_name;
use crate::util::{sha256_file_or_empty, sha256_hex};

/// 服务端内置字体清单(label/url/sha 与 template.iss 同源)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltInFont {
    pub label: String,
    pub url: String,
    pub sha256: String,
    /// 下载落盘文件名
    pub file: String,
}

/// 内置字体清单(15 项,顺序与 Go v1.0.2 一致)
pub fn built_in_fonts() -> Vec<BuiltInFont> {
    const TABLE: [(&str, &str, &str); 15] = [
        (
            "HarmonyOS Sans SC Medium",
            "6ed1553edccddc48eb27ff25d134a4a715cf54211238d4840b3038576cba1944",
            "HarmonyOS_Sans_SC_Medium.ttf",
        ),
        (
            "HarmonyOS Sans SC Regular",
            "297b088424be212207df2ce8b98e335468b782aa6b96832af0b8b773d711e2b1",
            "HarmonyOS_Sans_SC_Regular.ttf",
        ),
        (
            "HarmonyOS Sans SC Light",
            "dd366290b40861bc6ced85801e850ab66d6fe4c5b33bc43095a9747fa29288d8",
            "HarmonyOS_Sans_SC_Light.ttf",
        ),
        (
            "HarmonyOS Sans SC Bold",
            "43a424b85e47fb53a17b3b32026a71801f86f8e022ca6798d186b47d39fa5f01",
            "HarmonyOS_Sans_SC_Bold.ttf",
        ),
        (
            "HarmonyOS Sans SC Black",
            "5de9560908e88820df2e0a5ed9465bc44644ae2ce1cd6c194b76f2ed8e8f186e",
            "HarmonyOS_Sans_SC_Black.ttf",
        ),
        (
            "MiSans Regular",
            "7172aa1b5c703780ee12df3fe4c50481dde01f3b125a045a398000a88d032ae5",
            "MiSans-Regular.ttf",
        ),
        (
            "MiSans Normal",
            "fe0adb56147299e53d5b208a561d6ca7fe4ce5c727a5ead38ad9827b26024f3a",
            "MiSans-Normal.ttf",
        ),
        (
            "MiSans Medium",
            "93528275ee67039c1daeb2ef700625bcf72abab2d3f97e1b6afae6273b579fc1",
            "MiSans-Medium.ttf",
        ),
        (
            "MiSans Light",
            "4e6d58f0b53457d05c2fc3d49d98cff449262628bf59ab24cf74baa3493ec3fc",
            "MiSans-Light.ttf",
        ),
        (
            "MiSans Semibold",
            "7143f0160b52fa639c464f8dc904f01e1c1d28a6c514dd8d1fb99fcf28886258",
            "MiSans-Semibold.ttf",
        ),
        (
            "MiSans Demibold",
            "402d3ded24120a657916ab0c0253dfe1a2a21c8b4a6cb59be992c8a3288dcae4",
            "MiSans-Demibold.ttf",
        ),
        (
            "MiSans Bold",
            "250fb5c8d4657f103e332b0b948a995e45f2c159beb8d0528424e2d32ae421be",
            "MiSans-Bold.ttf",
        ),
        (
            "MiSans Heavy",
            "b739206dff2673c5d7d401cc847e0fc86d840e0f1be77c84503c069bc9fdad86",
            "MiSans-Heavy.ttf",
        ),
        (
            "阿里巴巴普惠体 3.0 Regular",
            "be33bc8d45ced30fa5c542f6f056565baf85003d4e079522110d76016f8a04e2",
            "AlibabaPuHuiTi-3-55-Regular.ttf",
        ),
        (
            "阿里巴巴普惠体 3.0 Bold",
            "d50f483fd8d9f95f9edbecdc199aee5fa9ddc5db8027f0d80334c3f502af61c8",
            "AlibabaPuHuiTi-3-85-Bold.ttf",
        ),
    ];
    let base = crate::endpoints::normalize(crate::endpoints::FALLBACK);
    TABLE
        .iter()
        .map(|(label, sha, file)| BuiltInFont {
            label: (*label).to_string(),
            url: if base.is_empty() {
                String::new()
            } else {
                format!("{base}/fonts/{file}")
            },
            sha256: (*sha).to_string(),
            file: (*file).to_string(),
        })
        .collect()
}

/// 字体库目录(程序目录下的 `font` 子目录,与游戏目录解耦):
/// 与 Go 版一致取应用数据目录下的 `font`。
pub fn font_dir(program_dir: &Path) -> PathBuf {
    program_dir.join("font")
}

/// 兜底字体路径(语言包无声明 / 解析失败时的固定名)
pub fn game_font_file(game_dir: &str, language: &str) -> PathBuf {
    crate::game::language_dir(game_dir, language).join("Font.ttf")
}

/// 游戏实际读取的字体文件路径:优先解析已装语言包 `font.binfab` 的
/// `$Font_OverrideName` 声明(实测 3.5.9 包声明 `languages/zh-Hans/A-zh-CN.ttf`),
/// 无包/无声明/解析失败回退固定名 `Font.ttf`。
pub fn resolve_game_font_file(game_dir: &str, language: &str) -> PathBuf {
    let lang_dir = crate::game::language_dir(game_dir, language);
    match extract_from_tfa(&lang_dir, "font.binfab") {
        Ok(Some(data)) => {
            let rel = font_override_name(&data);
            if !rel.is_empty() {
                let p = resolve_declared_font_path(game_dir, &rel);
                if !p.is_empty() {
                    return PathBuf::from(p);
                }
            }
            game_font_file(game_dir, language)
        }
        _ => game_font_file(game_dir, language),
    }
}

/// 已存在于字体库的字体
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalFont {
    pub file: String,
    /// 与游戏当前字体文件字节一致
    pub active: bool,
    /// 匹配到的内置字体 label(可空)
    pub built_in: String,
}

/// 列出字体库下的 ttf,并对照游戏当前字体文件标出当前激活项。
pub fn list_local_fonts(font_dir: &Path, game_font_path: &Path) -> Result<Vec<LocalFont>, String> {
    let entries = match std::fs::read_dir(font_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let active_sha = sha256_file_or_empty(game_font_path);
    let builtins = built_in_fonts();
    let mut out = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        if path.is_dir() {
            continue;
        }
        if !eq_ext(&path, ".ttf") {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        let sha = sha256_file_or_empty(&path);
        let active = !active_sha.is_empty() && sha.eq_ignore_ascii_case(&active_sha);
        let built_in = builtins
            .iter()
            .find(|b| b.file.eq_ignore_ascii_case(&name))
            .map(|b| b.label.clone())
            .unwrap_or_default();
        out.push(LocalFont {
            file: name,
            active,
            built_in,
        });
    }
    out.sort_by(|a, b| a.file.to_lowercase().cmp(&b.file.to_lowercase()));
    Ok(out)
}

/// 把字体字节(下载或导入)写入字体库;`sha_hex` 非空时校验。
pub fn save_font_bytes(
    font_dir: &Path,
    file_name: &str,
    data: &[u8],
    sha_hex: &str,
) -> Result<(), String> {
    if !eq_ext(Path::new(file_name), ".ttf") {
        return Err("仅支持 .ttf 字体文件".to_string());
    }
    std::fs::create_dir_all(font_dir).map_err(|e| e.to_string())?;
    let tmp = font_dir.join(format!("{file_name}.part"));
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    if !sha_hex.is_empty() {
        let got = sha256_hex(data);
        if !got.eq_ignore_ascii_case(sha_hex) {
            let _ = std::fs::remove_file(&tmp);
            return Err("字体校验失败(SHA-256 不匹配)".to_string());
        }
    }
    if let Err(e) = std::fs::rename(&tmp, font_dir.join(file_name)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// 把 `font_dir/<file>` 复制为游戏读取的字体文件(路径随 `font.binfab` 声明)。
pub fn activate_font(font_dir: &Path, game_font_path: &Path, file: &str) -> Result<(), String> {
    if file.contains("..") || file.contains('/') || file.contains('\\') {
        return Err("非法字体文件名".to_string());
    }
    let src = font_dir.join(file);
    if !src.is_file() {
        return Err(format!("字体文件不存在: {file}"));
    }
    if let Some(parent) = game_font_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // 游戏运行时会锁字体文件,这里如实返回 IO 错误
    std::fs::copy(&src, game_font_path).map_err(|e| e.to_string())?;
    Ok(())
}

/// 删除字体库中的字体;游戏当前正在使用的字体不允许删除。
pub fn delete_font(font_dir: &Path, game_font_path: &Path, file: &str) -> Result<(), String> {
    if file.is_empty() || file.contains("..") || file.contains('/') || file.contains('\\') {
        return Err("非法字体文件名".to_string());
    }
    let local = list_local_fonts(font_dir, game_font_path)?;
    let mut found = false;
    for lf in &local {
        if !lf.file.eq_ignore_ascii_case(file) {
            continue;
        }
        if lf.active {
            return Err("当前正在使用的字体不能删除".to_string());
        }
        found = true;
        break;
    }
    if !found {
        return Err("字体不存在".to_string());
    }
    std::fs::remove_file(font_dir.join(file)).map_err(|e| e.to_string())
}

/// 当前游戏字体的显示名:
/// 内置清单 sha 匹配 → ttf 内嵌字体名 → 字体库文件名 → 未知字体;
/// 字体文件不存在返回空串(前端显示「未安装」)。
pub fn current_font_label(font_dir: &Path, game_font_path: &Path) -> String {
    let sha = sha256_file_or_empty(game_font_path);
    if sha.is_empty() {
        return String::new();
    }
    for b in built_in_fonts() {
        if sha.eq_ignore_ascii_case(&b.sha256) {
            return b.label;
        }
    }
    let name = ttf_family_name(game_font_path);
    if !name.is_empty() {
        return name;
    }
    if let Ok(local) = list_local_fonts(font_dir, game_font_path) {
        for lf in local {
            if lf.active {
                return lf.file;
            }
        }
    }
    "未知字体".to_string()
}

/// 一个可供用户选择的语言包字体
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontChoiceFile {
    pub file: String,
    /// ttf 内嵌字体名(读不到时为空)
    pub label: String,
}

/// 安装后字体文件名无法自动确定时的待选择信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontChoice {
    pub declared: String,
    pub candidates: Vec<FontChoiceFile>,
}

/// 语言包 `font.binfab` 声明的字体文件名;读不到回退 `Font.ttf`。
pub fn declared_font_name(lang_dir: &Path) -> String {
    if let Ok(Some(data)) = extract_from_tfa(lang_dir, "font.binfab") {
        if !data.is_empty() {
            let rel = font_override_name(&data);
            if !rel.is_empty() {
                let base = rel
                    .replace('\\', "/")
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .to_string();
                if eq_ext(Path::new(&base), ".ttf") && !base.contains("..") {
                    return base;
                }
            }
        }
    }
    "Font.ttf".to_string()
}

/// 语言目录下是否已有任意 ttf
pub fn has_language_ttf(lang_dir: &Path) -> bool {
    let entries = match std::fs::read_dir(lang_dir) {
        Ok(e) => e,
        Err(_) => return false,
    };
    for ent in entries.flatten() {
        let p = ent.path();
        if !p.is_dir() && eq_ext(&p, ".ttf") {
            return true;
        }
    }
    false
}

/// 安装后检测是否需要用户选择字体:
/// `font.binfab` 声明的目标文件不存在,且语言目录里有多个 ttf 时返回候选。
pub fn detect_game_font_choice(lang_dir: &Path) -> Option<FontChoice> {
    let declared = declared_font_name(lang_dir);
    if lang_dir.join(&declared).exists() {
        return None;
    }
    let entries = std::fs::read_dir(lang_dir).ok()?;
    let mut files: Vec<FontChoiceFile> = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() || !eq_ext(&p, ".ttf") {
            continue;
        }
        let file = ent.file_name().to_string_lossy().to_string();
        let label = ttf_family_name(&p);
        files.push(FontChoiceFile { file, label });
    }
    if files.len() < 2 {
        return None;
    }
    files.sort_by(|a, b| a.file.to_lowercase().cmp(&b.file.to_lowercase()));
    Some(FontChoice {
        declared,
        candidates: files,
    })
}

/// 在语言包安装完成后,按 `font.binfab` 的 `$Font_OverrideName` 校正语言目录里的
/// ttf 文件名。返回被改名的原文件名(未改名返回空串)。
///
/// 规则(保守):目标文件已存在时不动;目标不存在且目录里只有 1 个 ttf 时把它改名;
/// 多个 ttf 时不自动猜测(由前端弹窗让用户选择)。
pub fn ensure_game_font_file_name(lang_dir: &Path) -> Result<String, String> {
    ensure_game_font_name(lang_dir, &declared_font_name(lang_dir))
}

pub fn ensure_game_font_name(lang_dir: &Path, declared: &str) -> Result<String, String> {
    if !eq_ext(Path::new(declared), ".ttf")
        || declared.contains('/')
        || declared.contains('\\')
        || declared.contains("..")
    {
        return Ok(String::new());
    }
    let target = lang_dir.join(declared);
    if target.exists() {
        return Ok(String::new());
    }
    let entries = match std::fs::read_dir(lang_dir) {
        Ok(e) => e,
        Err(e) => return Err(e.to_string()),
    };
    let mut candidates: Vec<String> = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if !eq_ext(&p, ".ttf") || name.eq_ignore_ascii_case(declared) {
            continue;
        }
        candidates.push(name);
    }
    if candidates.len() != 1 {
        return Ok(String::new());
    }
    let old = lang_dir.join(&candidates[0]);
    std::fs::rename(&old, &target).map_err(|e| format!("字体文件改名失败: {e}"))?;
    Ok(candidates[0].clone())
}

/// 扩展名比较;`want` 允许带点(`.ttf`)或不带点(`ttf`)。
///
/// 修移植 bug:`path.extension()` 返回**不带点**的扩展名,过去直接与 `".ttf"`
/// 比较恒为 false → `list_local_fonts` 永远返回空(已下载字体仍显示「下载」)、
/// `save_font_bytes` 拒绝一切导入、语言 ttf 检测失效。`mods::ext_eq` 是同款
/// 逻辑的正确写法(补点后比较)。
fn eq_ext(path: &Path, want: &str) -> bool {
    let want = want.strip_prefix('.').unwrap_or(want);
    path.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case(want))
        .unwrap_or(false)
}

#[cfg(test)]
mod probes {
    use super::*;

    /// 本机手工探针(只读):列出真实字体库的枚举结果,验证 built_in 匹配。
    /// cargo test -p trovepal-core probe_real_font_dir -- --ignored --nocapture
    #[test]
    #[ignore]
    fn probe_real_font_dir() {
        let base = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let dir = Path::new(&base).join("TrovePalTools").join("font");
        println!("font_dir = {}", dir.display());
        let fonts = list_local_fonts(&dir, Path::new("Z:/nonexistent-Font.ttf")).unwrap();
        for f in &fonts {
            println!(
                "{:<40} built_in={:?} active={}",
                f.file, f.built_in, f.active
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归:eq_ext 曾把 extension()("ttf",不带点)与 ".ttf"(带点)直接比较,
    /// 恒为 false → list_local_fonts 永远返回空(已下载字体仍显示「下载」)、
    /// save_font_bytes 拒绝一切导入。mods::ext_eq 是同款逻辑的正确写法。
    #[test]
    fn list_local_fonts_matches_built_in_by_filename() {
        let dir = std::env::temp_dir().join(format!("trovepal-font-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("HarmonyOS_Sans_SC_Regular.ttf"), b"ttf-bytes").unwrap();
        std::fs::write(dir.join("notafont.exe"), b"nope").unwrap();

        let fonts = list_local_fonts(&dir, Path::new("Z:/nonexistent.ttf")).unwrap();
        let names: Vec<&str> = fonts.iter().map(|f| f.file.as_str()).collect();
        assert_eq!(
            names,
            vec!["HarmonyOS_Sans_SC_Regular.ttf"],
            "ttf 应被列出,其他扩展名应被过滤"
        );
        assert_eq!(fonts[0].built_in, "HarmonyOS Sans SC Regular");
        assert!(!fonts[0].active);

        // save_font_bytes 同走 eq_ext:过去恒拒
        save_font_bytes(&dir, "MiSans-Regular.ttf", b"ttf-bytes", "").unwrap();
        assert!(dir.join("MiSans-Regular.ttf").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
