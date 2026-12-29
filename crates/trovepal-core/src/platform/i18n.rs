//! 界面语言(JSON 驱动)。
//!
//! 内嵌 `zh-Hans`(兜底基础层)与 `en`;数据目录 `langs\` 下用户可放任意
//! `<code>.json`(扁平点分 key + 保留键 `name` = 语言显示名,正文占位符 `{0}`/`{1}`)。
//!
//! 合并链:磁盘 `<code>.json` → 内嵌同码语言(非兜底码)→ 内嵌 `zh-Hans` 兜底 →
//! 单键查不到时回落 key 本身。坏 JSON/缺键不致白屏;前后端(托盘/通知/主页状态文本)
//! 共用同一份 JSON,语言切换全端生效。

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use once_cell::sync::Lazy;
use serde::Serialize;

use crate::appdata;

/// 内嵌语言包(与 1.0.2 的 go:embed 内容一致)
const EMBEDDED_ZH_HANS: &str = include_str!("../../locales/zh-Hans.json");
const EMBEDDED_EN: &str = include_str!("../../locales/en.json");

/// 兜底基础语言(始终内嵌,不依赖磁盘文件)
pub const BASE_LANG: &str = "zh-Hans";

/// 语言文件保留键:语言显示名(以该语言自身书写)
pub const NAME_KEY: &str = "name";

/// 内置语言码(顺序即展示顺序:兜底语言在前)
const BUILTIN_CODES: [&str; 2] = [BASE_LANG, "en"];

/// 内置语言文件修订号:界面内置文案有改动时 +1。
/// 升级到新修订号时会把内置语言文件重写一遍(旧版残留的磁盘文件会覆盖内嵌文案)。
/// 29:目录缓存提示；30:首次加载提示；31:目录页统一列表(排序+分类筛选)。
/// 32:目录页安装态徽章(已安装/需更新)。
/// 33:目录页「更新」按钮 + 模组页「有更新」徽章。
/// 34:模组页「有更新」筛选片的 tip。
/// 35:目录页分类标签中文名(catalog.kind.*)。
/// 36:Cosmetics=化妆品/Utility=功能特效; 徽章分位(分类进 meta, 安装态进按钮区);
///    热门行同时显示近期下载与总下载。
/// 37:旧版自动提醒(legacy.auto*/residue*):异处旧版卸载确认 + 直升残留清理确认。
/// 38:首跑自迁移(直升归位)提示 legacy.migrating + toast.migrateFail。
/// 39:更新模式策略(appupdate.forced*/quit + toast.appAuto*/appReinstallStarted)。
/// 40:启动 Glyph + hosts 加速(home.launch*/settings.hosts*/toast.hosts*/launch*)。
/// 41:启动卡片拆普通/「加速启动」两键；自动加速默认关，文案同步。
/// 42:启动固定走 Glyph 启动器（Steam 目标也回退注册表 Glyph），移除 Steam 协议文案。
/// 43:设置页显示已检测路径（Steam/Glyph Live/PTS + Glyph 启动器）。
/// 44:「自定义安装路径」分组改名「安装路径」（含检测结果）。
/// 45:设置页拆 tab（通用/网络加速/外观/安装/数据）。
/// 46:启动/加速独立成侧栏页，设置页去掉网络加速 tab。
/// 47:网站谷歌验证码加速（本地 CA + 443 反代）开关与提示。
/// 48:验证码证书范围改回“当前用户”，补 DoH 提示。
/// 49:验证码证书改为本机 Root 持久 CA（首次安装、复用、可卸载）。
/// 50:Firefox 可导入数据目录下的 captcha-ca.pem。
/// 51:hosts 状态区分“已应用/自动开启”，IP 以实际 hosts 块为准。
/// 52:现代 Firefox 默认读 Windows 证书库，修正说明。
/// 53:根证书行加“重置”，去掉长说明。
/// 54:加速按钮合并 hosts+验证码，去掉自动加速/验证码开关。
/// 55:加速独立于启动 Glyph，主按钮可开启/关闭加速。
/// 56:缩短启动卡片描述，避免被截断。
/// 57:卡片状态区分“加速中 / hosts 已应用”。
/// 58:加速服务独立一行；开=绿/关=红；证书显示到期日。
/// 59:Glyph 启动改为管理员（UAC）。
/// 60:Glyph 已在运行时提示需先退出才能以管理员重启。
/// 74:首启门支持直接填游戏路径（手填/浏览/无效提示），多目录选择弹窗，长提示自动换行。
/// 75:启动加速页新增「账号与社区」外链（Glyph/Trove 注册、Trovesaurus，未开验证码加速时提示）。
/// 76:修正 Trovesaurus 按钮文案（账号注册）；75 已落盘过旧文案，必须再升一版覆盖。
/// 77:设置页「数据」分栏新增应用缓存占用统计与一键清理入口。
/// 内置语言文件变更标记文件名。
/// 每次由内嵌 `zh-Hans.json` / `en.json` 的内容哈希自动生成，改动文案后
/// 无需再手动递增版本号，老用户升级启动时会自动刷新磁盘副本。
const BUILTIN_REV_FILE: &str = ".builtin-rev";

fn builtin_rev() -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for chunk in [EMBEDDED_ZH_HANS.as_bytes(), b"\0", EMBEDDED_EN.as_bytes()] {
        for &b in chunk {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    format!("fnv64:{h:016x}")
}

/// 界面语言列表项
#[derive(Debug, Clone, Serialize)]
pub struct UILang {
    pub code: String,
    pub name: String,
    pub current: bool,
}

/// 界面语言快照:当前码 + 可用列表 + 合并后全量文案
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub lang: String,
    pub langs: Vec<UILang>,
    pub strings: HashMap<String, String>,
}

type Table = Arc<HashMap<String, Arc<str>>>;
type EmbeddedTables = (HashMap<String, HashMap<String, Arc<str>>>, HashMap<String, String>);

pub struct State {
    pub current: String,
    /// 当前语言的合并文案表。用 Arc 包一层：
    /// 语言切换时换指针即可，读侧（`t()` / `t_arc()`）可以零拷贝地拿到快照。
    pub merged: Table,
}

pub static STATE: Lazy<Mutex<State>> = Lazy::new(|| {
    Mutex::new(State {
        current: BASE_LANG.to_string(),
        merged: Arc::new(HashMap::new()),
    })
});

/// 文案表的「代」：`set_language` 每成功应用一次就 +1。
/// 各线程的快照比对它来决定是否要重新取（见 `table()`）。
static TABLE_GEN: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// 本线程的文案表快照 `(代, 表)`。
    ///
    /// 为什么值得：`t()` 在渲染路径上每帧被调用约 150 次，原来每次都要抢
    /// `STATE` 的全局 Mutex（还会和托盘/自动检查线程争同一把锁）。
    /// 改成线程本地快照后，热路径只剩一次 Arc 克隆 + HashMap 查找。
    static SNAP: RefCell<Option<(u64, Table)>> = const { RefCell::new(None) };
}

/// 取当前线程可见的文案表。换代时（切语言）才回全局锁里换一次指针。
fn table() -> Table {
    let gen = TABLE_GEN.load(Ordering::Acquire);
    if let Some((g, snap)) = SNAP.with(|c| c.borrow().clone()) {
        if g == gen {
            return snap;
        }
    }
    let snap = match STATE.lock() {
        Ok(s) => Arc::clone(&s.merged),
        Err(_) => Arc::new(HashMap::new()),
    };
    SNAP.with(|c| *c.borrow_mut() = Some((gen, Arc::clone(&snap))));
    snap
}

/// 内嵌语言包解析结果(进程内不变)
static EMBEDDED: Lazy<EmbeddedTables> = Lazy::new(|| {
    let mut tables: HashMap<String, HashMap<String, Arc<str>>> = HashMap::new();
    let mut names: HashMap<String, String> = HashMap::new();
    for (code, raw) in [(BASE_LANG, EMBEDDED_ZH_HANS), ("en", EMBEDDED_EN)] {
        if let Some((name, map)) = parse_file(raw) {
            let map = map
                .into_iter()
                .map(|(k, v)| (k, Arc::<str>::from(v)))
                .collect();
            tables.insert(code.to_string(), map);
            names.insert(code.to_string(), name);
        }
    }
    (tables, names)
});

fn embedded_table(code: &str) -> Option<&'static HashMap<String, Arc<str>>> {
    EMBEDDED.0.get(code)
}

fn embedded_name(code: &str) -> &'static str {
    EMBEDDED.1.get(code).map(String::as_str).unwrap_or("")
}

/// 解析一份语言 JSON:返回 (显示名, 键表)。坏 JSON 返回 None。
fn parse_file(raw: &str) -> Option<(String, HashMap<String, String>)> {
    let all: HashMap<String, String> = serde_json::from_str(raw).ok()?;
    let mut name = String::new();
    let mut map = HashMap::with_capacity(all.len());
    for (k, v) in all {
        if k == NAME_KEY {
            name = v.trim().to_string();
            continue;
        }
        map.insert(k, v);
    }
    Some((name, map))
}

/// 应用数据目录下的 `langs` 目录(用户自加语言文件放这里)
pub fn dir() -> PathBuf {
    match appdata::ensure() {
        Ok(d) => d.join("langs"),
        Err(_) => appdata::exe_dir().join("langs"),
    }
}

/// 首次运行把内置语言落盘到 `langs\`(仅缺失时写,不覆盖用户编辑);
/// 内置文案修订号变化时刷新内置语言文件。
pub fn ensure_files() {
    let dir = dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    refresh_builtin_files(&dir);
    for (code, raw) in [(BASE_LANG, EMBEDDED_ZH_HANS), ("en", EMBEDDED_EN)] {
        let p = dir.join(format!("{code}.json"));
        if p.exists() {
            continue;
        }
        let _ = fs::write(&p, raw);
    }
}

fn refresh_builtin_files(dir: &std::path::Path) {
    let rev = builtin_rev();
    let rev_path = dir.join(BUILTIN_REV_FILE);
    if let Ok(b) = fs::read_to_string(&rev_path) {
        if b.trim() == rev {
            return;
        }
    }
    for (code, raw) in [(BASE_LANG, EMBEDDED_ZH_HANS), ("en", EMBEDDED_EN)] {
        let _ = fs::write(dir.join(format!("{code}.json")), raw);
    }
    let _ = fs::write(rev_path, rev);
}

/// 语言码是否可用(内置或 `langs\` 下存在合法 JSON)
fn available(code: &str) -> bool {
    if code.is_empty() {
        return false;
    }
    if embedded_table(code).is_some() {
        return true;
    }
    match fs::read_to_string(dir().join(format!("{code}.json"))) {
        Ok(raw) => parse_file(&raw).is_some(),
        Err(_) => false,
    }
}

/// 枚举可用语言:内置 ∪ `langs\` 下合法 `*.json`。每次调用重扫磁盘。
pub fn langs() -> Vec<UILang> {
    let cur = current();
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<UILang> = Vec::new();
    let add = |code: &str, name: &str, out: &mut Vec<UILang>, seen: &mut Vec<String>| {
        if code.is_empty() || seen.iter().any(|c| c == code) {
            return;
        }
        seen.push(code.to_string());
        let name = if name.is_empty() {
            code.to_string()
        } else {
            name.to_string()
        };
        out.push(UILang {
            code: code.to_string(),
            name,
            current: code == cur,
        });
    };

    // 兜底语言固定排第一,其余内置按码排序
    add(BASE_LANG, embedded_name(BASE_LANG), &mut out, &mut seen);
    for code in BUILTIN_CODES {
        if code != BASE_LANG {
            add(code, embedded_name(code), &mut out, &mut seen);
        }
    }

    let dir = dir();
    if let Ok(entries) = fs::read_dir(&dir) {
        let mut disks: Vec<(String, String)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if entry.path().is_dir() || !name.to_lowercase().ends_with(".json") {
                continue;
            }
            let code = name[..name.len() - 5].to_string();
            if seen.iter().any(|c| c == &code) {
                continue;
            }
            let raw = match fs::read_to_string(entry.path()) {
                Ok(r) => r,
                Err(_) => continue,
            };
            if let Some((n, _)) = parse_file(&raw) {
                disks.push((code, n));
            }
        }
        disks.sort_by(|a, b| a.0.cmp(&b.0));
        for (code, name) in disks {
            add(&code, &name, &mut out, &mut seen);
        }
    }
    out
}

/// 装配某语言的全量键表:内嵌 `zh-Hans` 底座 → 内嵌同码语言 → 磁盘文件(最优先)
fn load_merged(code: &str) -> HashMap<String, Arc<str>> {
    let mut out: HashMap<String, Arc<str>> = HashMap::new();
    if let Some(base) = embedded_table(BASE_LANG) {
        out.extend(base.iter().map(|(k, v)| (k.clone(), Arc::clone(v))));
    }
    if code != BASE_LANG {
        if let Some(m) = embedded_table(code) {
            out.extend(m.iter().map(|(k, v)| (k.clone(), Arc::clone(v))));
        }
    }
    if let Ok(raw) = fs::read_to_string(dir().join(format!("{code}.json"))) {
        if let Some((_, m)) = parse_file(&raw) {
            out.extend(m.into_iter().map(|(k, v)| (k, Arc::<str>::from(v))));
        }
    }
    out
}

/// 当前界面语言码
pub fn current() -> String {
    STATE
        .lock()
        .map(|s| s.current.clone())
        .unwrap_or_else(|_| BASE_LANG.to_string())
}

/// 应用界面语言:非法/文件已删的码回落兜底语言;返回生效码
pub fn set_language(code: &str) -> String {
    let code = code.trim();
    let code = if available(code) {
        code.to_string()
    } else {
        BASE_LANG.to_string()
    };
    let merged = load_merged(&code);
    if let Ok(mut s) = STATE.lock() {
        s.current = code.clone();
        s.merged = Arc::new(merged);
    }
    // 先换表再放代计数（Release），读侧的 Acquire 保证能看到新表
    TABLE_GEN.fetch_add(1, Ordering::Release);
    code
}

/// 启动装配:落盘缺失的内置语言文件并应用配置的语言
pub fn init(lang: &str) -> String {
    ensure_files();
    set_language(lang)
}

/// 零拷贝取当前语言文案（命中时仅克隆 `Arc<str>`）；缺失键回落 key 本身。
pub fn t_arc(key: &str) -> Arc<str> {
    let table = table();
    if let Some(v) = table.get(key) {
        if !v.is_empty() {
            return Arc::clone(v);
        }
    }
    Arc::from(key)
}

/// 取当前语言文案;`{0}{1}...` 依次替换 args;缺失键回落 key 本身(前端同构)
pub fn t(key: &str) -> String {
    let table = table();
    if let Some(v) = table.get(key) {
        if !v.is_empty() {
            return v.to_string();
        }
    }
    key.to_string()
}

/// 带占位符参数的取文案。
///
/// 单趟扫描替换 `{0}{1}...`:过去每个参数都 `format!("{{{i}}}")` 造占位符串
/// 再全文 `replace`——渲染路径每帧几十次调用,每次 N 个参数就是 N 次分配
/// + N 次全文扫描。顺带消掉旧实现的次序耦合(参数文本里含 `{1}` 会被后续
///   轮次二次替换)。
pub fn tf(key: &str, args: &[String]) -> String {
    let s = t(key);
    if args.is_empty() || !s.contains('{') {
        return s;
    }
    let mut out = String::with_capacity(s.len() + args.iter().map(|a| a.len() + 2).sum::<usize>());
    let mut rest = s.as_str();
    while let Some(brace) = rest.find('{') {
        out.push_str(&rest[..brace]);
        let after = &rest[brace + 1..];
        // `{N}`:到 `}` 之间必须是不带前导零的纯数字且落在 args 范围内,
        // 否则按字面量保留(旧实现的精确匹配连 `{00}`/`{01}` 都不动,保持一致)
        if let Some(close) = after.find('}') {
            let digits = &after[..close];
            let canonical = !digits.is_empty() && (close == 1 || !digits.starts_with('0'));
            if canonical {
                if let Ok(n) = digits.parse::<usize>() {
                    if let Some(a) = args.get(n) {
                        out.push_str(a);
                        rest = &after[close + 1..];
                        continue;
                    }
                }
            }
        }
        out.push('{');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// 显式查键(查不到返回 None,不回落),供 `target.` / `via.` 等动态键调用方自定兜底
pub fn lookup(key: &str) -> Option<String> {
    table()
        .get(key)
        .filter(|v| !v.is_empty())
        .map(|v| v.to_string())
}

/// 当前合并键表的副本(给前端全量下发)
pub fn strings() -> HashMap<String, String> {
    table()
        .iter()
        .map(|(k, v)| (k.clone(), v.to_string()))
        .collect()
}

/// 当前语言快照(GetI18n 数据源)
pub fn current_snapshot() -> Snapshot {
    Snapshot {
        lang: current(),
        langs: langs(),
        strings: strings(),
    }
}

/// 目标 id → 当前界面语言的显示名(未知 id 原样返回)
#[allow(dead_code)]
pub fn target_label(id: &str) -> String {
    lookup(&format!("target.{id}")).unwrap_or_else(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_file_extracts_display_name() {
        let (name, map) = parse_file(r#"{"name":"简体中文","a.b":"你好"}"#).unwrap();
        assert_eq!(name, "简体中文");
        assert_eq!(map.get("a.b").map(String::as_str), Some("你好"));
        // `name` 是语言显示名，不能混进文案表（否则会被当成普通键下发）
        assert!(!map.contains_key("name"));
    }

    #[test]
    fn parse_file_rejects_broken_json() {
        assert!(parse_file("{not json}").is_none());
    }

    #[test]
    fn tf_replaces_placeholders_for_missing_key() {
        // 用不存在的键 → 回落成键本身，这样只验证占位符替换、不依赖具体文案
        let s = tf("__k__{0}-{1}", &["a".to_string(), "b".to_string()]);
        assert_eq!(s, "__k__a-b");
    }

    #[test]
    fn tf_keeps_literal_braces_and_never_resubstitutes_args() {
        // 非占位符花括号按字面量保留(不会把 `{x} and {}` 吃掉)
        let s = tf("__k__{x} and {}", &["a".to_string()]);
        assert_eq!(s, "__k__{x} and {}");
        // 参数文本里的 `{1}` 不被后续轮次二次替换(单趟扫描;旧实现会把
        // 它再换成 args[1])
        let s = tf("__k__{0}!", &["{1}".to_string(), "X".to_string()]);
        assert_eq!(s, "__k__{1}!");
    }

    #[test]
    fn font_download_confirm_keys_exist_in_both_locales() {
        for raw in [EMBEDDED_ZH_HANS, EMBEDDED_EN] {
            let (_, map) = parse_file(raw).expect("embedded locale must parse");
            assert!(map.contains_key("main.fontDownloadTitle"));
            assert!(map.contains_key("main.fontDownloadConfirm"));
        }
    }

    #[test]
    fn catalog_keys_exist_in_both_locales() {
        for raw in [EMBEDDED_ZH_HANS, EMBEDDED_EN] {
            let (_, map) = parse_file(raw).expect("embedded locale must parse");
            for key in [
                "nav.catalog",
                "catalog.hot",
                "catalog.installed",
                "catalog.needsUpdate",
                "catalog.updateBtn",
                "catalog.updating",
                "catalog.updateTip",
                "catalog.viewImage",
                "catalog.previewFailed",
                "catalog.openPageTip",
                "catalog.all",
                "catalog.sortHot",
                "catalog.sortDownloads",
                "catalog.sortDate",
                "catalog.sortName",
                "catalog.clearFilters",
                "catalog.download",
                "catalog.error",
                "catalog.formatUnsupported",
            ] {
                assert!(map.contains_key(key), "missing {key}");
            }
            // 统一列表后已删除的键不得残留
            assert!(!map.contains_key("catalog.clearSearch"));
        }
    }

    /// 模组页「有更新」徽章与筛选片的键必须两语言齐备(REV 33/34)。
    #[test]
    fn mods_update_keys_exist_in_both_locales() {
        for raw in [EMBEDDED_ZH_HANS, EMBEDDED_EN] {
            let (_, map) = parse_file(raw).expect("embedded locale must parse");
            assert!(map.contains_key("mods.hasUpdate"), "missing mods.hasUpdate");
            assert!(
                map.contains_key("mods.hasUpdateTip"),
                "missing mods.hasUpdateTip"
            );
            assert!(
                map.contains_key("mods.updateFilterTip"),
                "missing mods.updateFilterTip"
            );
        }
    }

    /// 旧版自动提醒与直升残留清理的键必须两语言齐备(REV 37)。
    #[test]
    fn legacy_cleanup_keys_exist_in_both_locales() {
        for raw in [EMBEDDED_ZH_HANS, EMBEDDED_EN] {
            let (_, map) = parse_file(raw).expect("embedded locale must parse");
            for key in [
                "legacy.autoTitle",
                "legacy.autoText",
                "legacy.autoOk",
                "legacy.residueTitle",
                "legacy.residueText",
                "legacy.residueOk",
                "legacy.residueRow",
                "toast.residueCleaned",
                "legacy.migrating",
                "toast.migrateFail",
                "appupdate.forcedTitle",
                "appupdate.forcedText",
                "appupdate.quit",
                "toast.appAutoInstall",
                "toast.appAutoDeferred",
                "toast.appReinstallStarted",
            ] {
                assert!(map.contains_key(key), "missing {key}");
            }
        }
    }

    /// 目录页分类标签的中文名(REV 35)只在 zh 有键(en 回落英文原名);
    /// NPCs 按用户要求保留原文,无键。
    #[test]
    fn catalog_kind_chinese_keys_exist() {
        let (_, map) = parse_file(EMBEDDED_ZH_HANS).expect("embedded zh must parse");
        for kind in [
            "Costumes",
            "Mounts",
            "Allies",
            "GUI",
            "Cosmetics",
            "Dragons",
            "Utility",
            "Wings",
            "Waypoint",
            "Mag Riders",
            "Boats and Sails",
            "Helmets",
            "Language",
            "Banners",
            "Fishing",
        ] {
            assert!(
                map.contains_key(&format!("catalog.kind.{kind}")),
                "missing catalog.kind.{kind}"
            );
        }
        assert!(
            !map.contains_key("catalog.kind.NPCs"),
            "NPCs 按用户要求保留原文,不应有键"
        );
    }

    /// 启动 + hosts 加速的键必须两语言齐备(REV 40)。
    #[test]
    fn launch_hosts_keys_exist_in_both_locales() {
        for raw in [EMBEDDED_ZH_HANS, EMBEDDED_EN] {
            let (_, map) = parse_file(raw).expect("embedded locale must parse");
            for key in [
                "home.launchTitle",
                "home.launchDesc",
                "home.launchBtn",
                "home.launchAccel",
                "home.launchAccelTip",
                "home.launchStatusAccelerating",
                "home.launchStatusCaptchaRunning",
                "home.launchStatusHostsApplied",
                "home.launchAccelOff",
                "home.launchAccelOffTip",
                "home.serviceTitle",
                "home.serviceDesc",
                "home.accelGameUpdate",
                "home.accelCaptcha",
                "home.accelHintActive",
                "home.accelHintAllOn",
                "home.accelHintPartial",
                "home.accelHintEmpty",
                "home.accelStart",
                "home.accelStartTip",
                "home.accelStop",
                "home.accelStopTip",
                "home.serviceCaptchaSelectedDesc",
                "home.serviceUpdateDesc",
                "home.serviceUpdateRunningDesc",
                "home.serviceUpdateOnTip",
                "home.serviceUpdateOffTip",
                "home.serviceRunningDesc",
                "home.serviceHostsDesc",
                "home.serviceOn",
                "home.serviceOff",
                "home.serviceOnTip",
                "home.serviceOffTip",
                "home.launchBusy",
                "home.launchStatusOn",
                "home.launchStatusOff",
                "home.launchStatusUu",
                "home.launchStatusNone",
                "home.launchStatusAppliedManual",
                "home.launchStatusArmed",
                "nav.launch",
                "nav.launchTagline",
                "launch.title",
                "launch.subtitle",
                "launch.currentTarget",
                "launch.installSettings",
                "launch.accelSettings",
                "launch.accelSettingsTip",
                "launch.captchaSec",
                "launch.captchaEnable",
                "launch.captchaEnableHint",
                "launch.captchaStatus",
                "launch.captchaOff",
                "launch.captchaStarting",
                "launch.captchaOn",
                "launch.captchaOnNode",
                "launch.captchaStopped",
                "launch.captchaStop",
                "launch.captchaCleanup",
                "launch.captchaCleanupTip",
                "launch.captchaCert",
                "launch.captchaCertInstalled",
                "launch.captchaCertMissing",
                "launch.captchaCertUninstall",
                "launch.captchaCertUninstallTip",
                "launch.captchaCertReset",
                "launch.captchaCertResetTip",
                "launch.captchaOnHint",
                "launch.captchaHint",
                "launch.captchaErrUnknown",
                "launch.captchaHelperGone",
                "launch.captchaResidual",
                "launch.captchaTimeout",
                "toast.captchaOn",
                "toast.accelCaptchaOn",
                "toast.captchaCancelled",
                "toast.captchaOff",
                "toast.accelOn",
                "toast.accelOnNode",
                "toast.accelOff",
                "toast.captchaFail",
                "toast.captchaTimeout",
                "toast.captchaStopTimeout",
                "toast.captchaCertFail",
                "toast.captchaCertUninstalled",
                "toast.captchaCertUninstallFail",
                "toast.captchaCertReset",
                "toast.captchaCertResetFail",
                "toast.captchaCleaned",
                "settings.hostsSec",
                "settings.secDetectedPaths",
                "settings.pathGlyphLauncher",
                "settings.tabGeneral",
                "settings.tabAccel",
                "settings.tabLook",
                "settings.tabInstall",
                "settings.tabData",
                "settings.hostsEnable",
                "settings.hostsEnableHint",
                "settings.hostsDetect",
                "settings.hostsDetectTip",
                "settings.hostsApply",
                "settings.hostsRemove",
                "settings.hostsIp",
                "settings.hostsRate",
                "settings.hostsAt",
                "settings.hostsUu",
                "settings.hostsHint",
                "settings.hostsNone",
                "toast.hostsApplied",
                "toast.hostsAppliedPlain",
                "toast.accelModeSaveFail",
                "toast.hostsDetected",
                "toast.hostsRemoved",
                "toast.hostsUuSkip",
                "toast.hostsCancelled",
                "toast.hostsFail",
                "toast.launchGlyph",
                "toast.launchGlyphRunning",
                "toast.launchFail",
                "toast.launchAdminCancelled",
                "toast.launchNoDir",
                "toast.gameRunning",
            ] {
                assert!(map.contains_key(key), "missing {key}");
            }
        }
    }

    #[test]
    fn zh_and_en_have_identical_keys() {
        let (_, zh) = parse_file(EMBEDDED_ZH_HANS).expect("zh-Hans.json 应为合法 JSON");
        let (_, en) = parse_file(EMBEDDED_EN).expect("en.json 应为合法 JSON");
        let mut only_zh: Vec<&str> = zh
            .keys()
            .filter(|k| !en.contains_key(k.as_str()))
            .map(String::as_str)
            .collect();
        let mut only_en: Vec<&str> = en
            .keys()
            .filter(|k| !zh.contains_key(k.as_str()))
            .map(String::as_str)
            .collect();
        only_zh.sort_unstable();
        only_en.sort_unstable();
        assert!(
            only_zh.is_empty() && only_en.is_empty(),
            "双语键不一致 only_zh={only_zh:?} only_en={only_en:?}"
        );
    }
}
