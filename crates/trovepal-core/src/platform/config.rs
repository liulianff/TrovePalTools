//! `configure.ini`(v3 格式)读写与历史格式迁移。
//!
//! ini 结构:
//! - 全局 `[Settings]`:`backend_url` / `language` / `download_path` / `check_interval`
//!   / `auto_start` / `theme` / `ui_lang` / `animations` / `active_target` /
//!   `custom_live` / `custom_pts`
//! - 6 个目标节 `[SteamLive]` `[SteamPTS]` `[GlyphLive]` `[GlyphPTS]`
//!   `[CustomLive]` `[CustomPTS]`,各存 `current_version` / `latest_version` /
//!   `last_check_at` / `disabled_mods`
//!
//! 历史格式迁移(启动时执行并回写):
//! - v2:`active_platform` + `[steam]` / `[glyph]`(`game_dir` / `current_version`)
//! - v1:`[Settings]` 平铺 `game_dir` / `current_version`

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::appdata;

/// 平台标识(旧格式遗留语义,迁移用)
#[allow(dead_code)]
pub const PLATFORM_STEAM: &str = "steam";
pub const PLATFORM_GLYPH: &str = "glyph";

/// 6 个目标 id(保存时按此固定顺序写节)
pub const TARGET_IDS: [&str; 6] = [
    "SteamLive",
    "SteamPTS",
    "GlyphLive",
    "GlyphPTS",
    "CustomLive",
    "CustomPTS",
];

/// 是否合法目标 id
pub fn is_target_id(id: &str) -> bool {
    TARGET_IDS.contains(&id)
}

/// 单目标槽位:已装汉化版本 + 最近一次检查到的服务端版本 + 该目标的模组启禁档案
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TargetCfg {
    #[serde(rename = "CurrentVersion")]
    pub current_version: String,
    #[serde(rename = "LatestVersion")]
    pub latest_version: String,
    #[serde(rename = "LastCheckAt")]
    pub last_check_at: String,
    #[serde(rename = "DisabledMods")]
    pub disabled_mods: String,
}

/// 应用配置。字段名与 1.0.2 的 Go 结构体保持一致 —— 前端拿到的 JSON 键名不能变。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(rename = "BackendURL")]
    pub backend_url: String,
    /// 应用更新渠道："" / "auto"（优先 GitHub，失败时回落官方）、"server"（仅官方）、"github"（仅 GitHub Releases）
    #[serde(rename = "UpdateChannel")]
    pub update_channel: String,
    /// 可选 GitHub Release 下载加速前缀（如 `https://gh-proxy.com/`）；
    /// 留空走默认内置镜像，填 `direct` / `off` / `none` 强制直连 GitHub。
    #[serde(rename = "GithubProxy")]
    pub github_proxy: String,
    #[serde(rename = "Language")]
    pub language: String,
    #[serde(rename = "DownloadPath")]
    pub download_path: String,
    #[serde(rename = "CheckIntervalMs")]
    pub check_interval_ms: i64,
    #[serde(rename = "AutoStart")]
    pub auto_start: bool,
    #[serde(rename = "Theme")]
    pub theme: String,
    #[serde(rename = "UILang")]
    pub ui_lang: String,
    #[serde(rename = "Animations")]
    pub animations: bool,
    #[serde(rename = "ActiveTarget")]
    pub active_target: String,
    #[serde(rename = "CustomLive")]
    pub custom_live: String,
    #[serde(rename = "CustomPTS")]
    pub custom_pts: String,
    /// 旧版(Wails)异处安装的启动自动提醒已弹过:用户看到过即永久关闭,
    /// 主页横幅/设置页仍可手动卸载
    #[serde(rename = "LegacyPromptOff")]
    pub legacy_prompt_off: bool,
    /// 直升残留清理提醒已弹过(同上;主页横幅仍可手动清理)
    #[serde(rename = "ResiduePromptOff")]
    pub residue_prompt_off: bool,
    /// 首跑自迁移最近一次发起时间(Unix 秒;0=从未发起)。发起即写值:
    /// 失败也不反复自动重试,回退到残留清理弹窗路径
    #[serde(rename = "SelfMigrateAt")]
    pub self_migrate_at: i64,
    /// 启动 Glyph 前自动检测并应用 hosts 加速
    #[serde(rename = "HostsAccel")]
    pub hosts_accel: bool,
    /// 上次探测出的最优边缘 IP(空=从未检测)
    #[serde(rename = "HostsAccelIp")]
    pub hosts_accel_ip: String,
    /// 上次探测时间(Unix 秒;0=从未检测)
    #[serde(rename = "HostsAccelAt")]
    pub hosts_accel_at: i64,
    /// 上次探测吞吐(KB/s,仅展示)
    #[serde(rename = "HostsAccelKbps")]
    pub hosts_accel_kbps: i64,
    /// 加速选择:游戏更新(hosts)
    #[serde(rename = "AccelGameUpdate")]
    pub accel_game_update: bool,
    /// 加速选择:谷歌验证码(本地反代)
    #[serde(rename = "AccelCaptcha")]
    pub accel_captcha: bool,
    /// 加速服务范围:true=仅游戏更新(hosts),false=同时启动网站验证码
    #[serde(rename = "Targets")]
    pub targets: HashMap<String, TargetCfg>,
    /// 匿名使用统计:启动后上报随机安装 ID + 版本(24h 最多一次)。
    /// 只用于统计「有多少人在用」,不含账号/游戏数据;设置 → 数据可关闭
    #[serde(rename = "ReportUsage")]
    pub report_usage: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            backend_url: String::new(),
            update_channel: String::new(),
            github_proxy: String::new(),
            language: "zh-Hans".to_string(),
            // 相对路径按应用数据目录解析,见 updater::run_once
            download_path: "downloads".to_string(),
            check_interval_ms: 3_600_000,
            auto_start: true,
            theme: "dark".to_string(),
            ui_lang: "zh-Hans".to_string(),
            animations: true,
            active_target: "SteamLive".to_string(),
            custom_live: String::new(),
            custom_pts: String::new(),
            legacy_prompt_off: false,
            residue_prompt_off: false,
            self_migrate_at: 0,
            hosts_accel: false,
            hosts_accel_ip: String::new(),
            hosts_accel_at: 0,
            hosts_accel_kbps: 0,
            accel_game_update: true,
            accel_captcha: true,
            targets: HashMap::new(),
            report_usage: true,
        }
    }
}

impl Config {
    /// 收敛逻辑。`active_target` 留空合法(迁移时选默认),非法值回落 `SteamLive`。
    pub fn normalize(&mut self) {
        if self.check_interval_ms < 60_000 {
            self.check_interval_ms = 3_600_000; // 下限 1 分钟,防误填打爆服务端
        }
        self.backend_url = self.backend_url.trim().trim_end_matches('/').to_string();
        self.github_proxy = self.github_proxy.trim().to_string();
        // 官方域名不再落盘到 configure.ini：统一归空，由编译期注入的
        // endpoints::PRIMARY / FALLBACK 决定；仅保留用户显式填写的自定义地址。
        if !self.backend_url.is_empty() && crate::endpoints::is_official(&self.backend_url) {
            self.backend_url.clear();
        }
        if !self.active_target.is_empty() && !is_target_id(&self.active_target) {
            self.active_target = "SteamLive".to_string();
        }
        self.active_target = self.active_target.trim().to_string();
        if self.ui_lang.trim().is_empty() {
            self.ui_lang = "zh-Hans".to_string();
        }
        self.hosts_accel_ip = self.hosts_accel_ip.trim().to_string();
        if !self.hosts_accel_ip.is_empty()
            && self.hosts_accel_ip.parse::<std::net::Ipv4Addr>().is_err()
        {
            self.hosts_accel_ip.clear();
        }
        if self.hosts_accel_at < 0 {
            self.hosts_accel_at = 0;
        }
        if self.hosts_accel_kbps < 0 {
            self.hosts_accel_kbps = 0;
        }
    }

    /// 取目标槽位(无则建零值,改动即生效)
    pub fn target_cfg(&mut self, id: &str) -> &mut TargetCfg {
        self.targets.entry(id.to_string()).or_default()
    }

    /// 读目标槽位副本(不插入)
    pub fn target_cfg_ref(&self, id: &str) -> TargetCfg {
        self.targets.get(id).cloned().unwrap_or_default()
    }

    /// 空槽位对齐旧默认 `0.0.0`
    pub fn active_current_version(&self) -> String {
        let v = self.target_cfg_ref(&self.active_target).current_version;
        if v.is_empty() {
            "0.0.0".to_string()
        } else {
            v
        }
    }

    pub fn set_active_current_version(&mut self, v: &str) {
        let id = self.active_target.clone();
        self.target_cfg(&id).current_version = v.to_string();
    }

    /// 旧格式(v1 平铺 / v2 双平台节)归类到目标体系,返回是否变更。
    /// `steam_dir` / `glyph_dir` 为两平台注册表探测的 Live 目录,用于 game_dir 归类。
    pub fn migrate_legacy(
        &mut self,
        legacy_active_platform: &str,
        platforms: &LegacyPlatforms,
        steam_dir: &str,
        glyph_dir: &str,
    ) -> bool {
        let mut changed = false;

        // v2:active_platform → active_target
        if !legacy_active_platform.is_empty()
            && (self.active_target.is_empty() || !is_target_id(&self.active_target))
        {
            self.active_target = if legacy_active_platform == PLATFORM_GLYPH {
                "GlyphLive".to_string()
            } else {
                "SteamLive".to_string()
            };
            changed = true;
        }

        // v2:平台节 → 目标节
        for (leg, target_id, detect_dir) in [
            (platforms.steam.clone(), "SteamLive", steam_dir),
            (platforms.glyph.clone(), "GlyphLive", glyph_dir),
        ] {
            if leg.game_dir.is_empty() && leg.current_version.is_empty() {
                continue;
            }
            {
                let tc = self.target_cfg(target_id);
                if tc.current_version.is_empty() && !leg.current_version.is_empty() {
                    tc.current_version = leg.current_version.clone();
                }
            }
            // 旧 game_dir:与该平台探测的 Live 目录一致则丢弃(探测即权威),
            // 不一致说明是手动指定的特殊目录 → 落到自定义 Live
            if !leg.game_dir.is_empty()
                && !eq_fold(trim_seps(&leg.game_dir), trim_seps(detect_dir))
                && self.custom_live.is_empty()
            {
                self.custom_live = leg.game_dir.clone();
            }
            changed = true;
        }

        // v1:[Settings] 平铺 game_dir / current_version
        let flat = &platforms.flat;
        if !flat.game_dir.is_empty() || !flat.current_version.is_empty() {
            let mut target = self.active_target.clone();
            if target.is_empty() || !is_target_id(&target) {
                target = "SteamLive".to_string();
            }
            let tc = self.target_cfg(&target);
            if tc.current_version.is_empty() && !flat.current_version.is_empty() {
                tc.current_version = flat.current_version.clone();
                changed = true;
            }
            if !flat.game_dir.is_empty() && self.custom_live.is_empty() {
                self.custom_live = flat.game_dir.clone();
                changed = true;
            }
        }

        // active_target 仍未定:按探测结果选默认(Steam 优先,与旧探测链同序)
        if self.active_target.is_empty() || !is_target_id(&self.active_target) {
            self.active_target = if !steam_dir.is_empty() {
                "SteamLive".to_string()
            } else if !glyph_dir.is_empty() {
                "GlyphLive".to_string()
            } else {
                "SteamLive".to_string()
            };
            changed = true;
        }
        changed
    }

    /// 自定义目标且路径非空 = 用户显式填写过：盘暂时离线时保持选择，
    /// 否则会把译包装到另一份游戏里。路径为空说明配置本身是坏的，照常收敛。
    fn active_is_explicit_custom(&self) -> bool {
        let root = if self.active_target.eq_ignore_ascii_case("CustomLive") {
            self.custom_live.trim()
        } else if self.active_target.eq_ignore_ascii_case("CustomPTS") {
            self.custom_pts.trim()
        } else {
            ""
        };
        !root.is_empty()
    }

    /// 目标可用性收敛：`active_target` 必须指向一个真实存在(已探测到)的目标。
    ///
    /// `available` 是调用方按偏好顺序给出的目标 id(Steam Live → … → 自定义)。
    /// 首启(默认值 SteamLive)与"Steam 版被卸载后改用 Glyph"这类配置漂移都在这里
    /// 收敛到第一个可用目标，否则界面会停在一条根本不存在的路径上。
    ///
    /// 自定义目标(CustomLive/CustomPTS)不参与自动改选：路径是用户显式填写的，
    /// 移动盘暂时离线时改走别的目标会把译包装到另一份游戏里。等盘回来仍按原选择工作。
    ///
    /// 返回是否发生变更。
    pub fn ensure_active_target(&mut self, available: &[String]) -> bool {
        if let Some(id) = available.iter().find(|id| eq_fold(id, &self.active_target)) {
            // 大小写不一致时规范成可用列表里的写法
            if self.active_target != *id {
                self.active_target = id.clone();
                return true;
            }
            return false;
        }
        if available.is_empty() || self.active_is_explicit_custom() {
            return false;
        }
        self.active_target = available[0].clone();
        true
    }

    /// 是否该让用户在多个已探测目标里挑一个：当前目标不在列表里、列表多于
    /// 一个、且不是用户显式填写的自定义目标(离线时保持原选择)。
    /// 首启检测到多份安装时走选择弹窗，而不是悄悄替用户选第一个。
    pub fn needs_target_choice(&self, available: &[String]) -> bool {
        available.len() > 1
            && !available.iter().any(|id| eq_fold(id, &self.active_target))
            && !self.active_is_explicit_custom()
    }

    /// 所有目标档案皆空 → 需要用 Trove.cfg 现状做初始种子
    pub fn need_seed_mods_profiles(&self) -> bool {
        TARGET_IDS
            .iter()
            .all(|id| self.target_cfg_ref(id).disabled_mods.is_empty())
    }

    /// 用同一份序列化档案初始化全部目标
    pub fn seed_mods_profiles(&mut self, serialized: &str) {
        if serialized.is_empty() {
            return;
        }
        for id in TARGET_IDS {
            self.target_cfg(id).disabled_mods = serialized.to_string();
        }
    }
}

/// 旧格式遗留的单个目录/版本
#[derive(Debug, Clone, Default)]
pub struct LegacyPlatform {
    pub game_dir: String,
    pub current_version: String,
}

/// 旧格式遗留字段集合(v2 平台节 + v1 平铺)
#[derive(Debug, Clone, Default)]
pub struct LegacyPlatforms {
    pub steam: LegacyPlatform,
    pub glyph: LegacyPlatform,
    /// v1:`[Settings]` 平铺的 game_dir / current_version
    pub flat: LegacyPlatform,
}

/// ini 解析结果
pub struct ParsedIni {
    pub cfg: Config,
    pub legacy: LegacyPlatforms,
    pub legacy_active_platform: String,
}

/// `configure.ini` 的完整路径;数据目录不可创建时退回 exe 同级。
pub fn path() -> PathBuf {
    match appdata::ensure() {
        Ok(dir) => dir.join("configure.ini"),
        Err(_) => appdata::exe_dir().join("configure.ini"),
    }
}

/// 按节解析 ini。新目标节直读;`[steam]`/`[glyph]` 进遗留平台节;
/// `[Settings]` 的旧 `game_dir`/`current_version` 进遗留平铺字段。
pub fn load(path: &Path) -> ParsedIni {
    let mut cfg = Config::default();
    let mut legacy = LegacyPlatforms::default();
    let mut legacy_active_platform = String::new();

    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        // 首次运行没有配置文件:按默认配置走,无需留痕
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            // 读失败(被占用/权限/非 UTF-8)不能静默当空配置:load 返回全默认后,
            // 下一次 save(启禁/切目标/改设置都会写)会把用户档案整个覆盖掉。
            // 留痕 + 尽力把原文件备份成 .bak(非 UTF-8 这类「读不了但拷得动」
            // 的场景能救回数据)。
            crate::diag::error(
                "config",
                format!(
                    "读取 {} 失败({e}),按默认配置启动,原文件已尝试备份",
                    path.display()
                ),
            );
            let bak = path.with_extension("ini.bak");
            let _ = fs::copy(path, &bak);
            String::new()
        }
    };
    if text.is_empty() {
        cfg.normalize();
        return ParsedIni {
            cfg,
            legacy,
            legacy_active_platform,
        };
    }

    let mut sec = "settings".to_string();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && !line.contains('=') {
            sec = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let (k, v) = match line.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        let key = k.trim().to_lowercase();
        let val = v.trim().to_string();
        match sec.to_lowercase().as_str() {
            "steam" => match key.as_str() {
                "game_dir" => legacy.steam.game_dir = val,
                "current_version" => legacy.steam.current_version = val,
                _ => {}
            },
            "glyph" => match key.as_str() {
                "game_dir" => legacy.glyph.game_dir = val,
                "current_version" => legacy.glyph.current_version = val,
                _ => {}
            },
            "settings" => match key.as_str() {
                "backend_url" => {
                    if !val.is_empty() {
                        cfg.backend_url = val;
                    }
                }
                "update_channel" => {
                    cfg.update_channel = val;
                }
                "github_proxy" => {
                    cfg.github_proxy = val;
                }
                "language" => {
                    if !val.is_empty() {
                        cfg.language = val;
                    }
                }
                "download_path" => {
                    if !val.is_empty() {
                        cfg.download_path = val;
                    }
                }
                "check_interval" => {
                    if let Ok(n) = val.parse::<i64>() {
                        if n > 0 {
                            cfg.check_interval_ms = n;
                        }
                    }
                }
                "auto_start" => cfg.auto_start = first_num(&val, "1") != "0",
                "theme" => {
                    cfg.theme = if val != "light" {
                        "dark".to_string()
                    } else {
                        val
                    };
                }
                "ui_lang" => cfg.ui_lang = val,
                "animations" => cfg.animations = first_num(&val, "1") != "0",
                "legacy_prompt_off" => cfg.legacy_prompt_off = first_num(&val, "0") == "1",
                "residue_prompt_off" => cfg.residue_prompt_off = first_num(&val, "0") == "1",
                "self_migrate_at" => {
                    cfg.self_migrate_at = first_num(&val, "0").parse().unwrap_or(0)
                }
                "hosts_accel" => cfg.hosts_accel = first_num(&val, "0") == "1",
                "hosts_accel_ip" => cfg.hosts_accel_ip = val,
                "hosts_accel_at" => cfg.hosts_accel_at = first_num(&val, "0").parse().unwrap_or(0),
                "hosts_accel_kbps" => {
                    cfg.hosts_accel_kbps = first_num(&val, "0").parse().unwrap_or(0)
                }
                "accel_game_update" => cfg.accel_game_update = first_num(&val, "1") != "0",
                "accel_captcha" => cfg.accel_captcha = first_num(&val, "1") != "0",
                "report_usage" => cfg.report_usage = first_num(&val, "1") != "0",
                "active_platform" => legacy_active_platform = val.to_lowercase(),
                "active_target" => cfg.active_target = val,
                "custom_live" => cfg.custom_live = val,
                "custom_pts" => cfg.custom_pts = val,
                "game_dir" => legacy.flat.game_dir = val,
                "current_version" => legacy.flat.current_version = val,
                // 旧版 mods_target= 键已废弃,静默忽略保证旧 ini 可无损升级
                _ => {}
            },
            other => {
                // 目标节(大小写不敏感匹配 id)
                if let Some(id) = TARGET_IDS.iter().find(|id| eq_fold(id, other)) {
                    let tc = cfg.target_cfg(id);
                    match key.as_str() {
                        "current_version" => tc.current_version = val,
                        "latest_version" => tc.latest_version = val,
                        "last_check_at" => tc.last_check_at = val,
                        "disabled_mods" => tc.disabled_mods = val,
                        _ => {}
                    }
                }
            }
        }
    }
    cfg.normalize();
    ParsedIni {
        cfg,
        legacy,
        legacy_active_platform,
    }
}

/// 整份重写:固定写 6 个目标节(含空值),旧格式键/节不再输出 → 首次保存即升级。
pub fn save(path: &Path, cfg: &Config) -> std::io::Result<()> {
    let mut cfg = cfg.clone();
    cfg.normalize();
    let active = if is_target_id(&cfg.active_target) {
        cfg.active_target.clone()
    } else {
        "SteamLive".to_string()
    };

    let mut b = String::new();
    b.push_str("[Settings]\r\n");
    if !cfg.backend_url.is_empty() {
        b.push_str(&format!("backend_url={}\r\n", cfg.backend_url));
    }
    if !cfg.update_channel.is_empty() {
        b.push_str(&format!("update_channel={}\r\n", cfg.update_channel));
    }
    if !cfg.github_proxy.is_empty() {
        b.push_str(&format!("github_proxy={}\r\n", cfg.github_proxy));
    }
    b.push_str(&format!("language={}\r\n", cfg.language));
    b.push_str(&format!("download_path={}\r\n", cfg.download_path));
    b.push_str(&format!("check_interval={}\r\n", cfg.check_interval_ms));
    b.push_str(if cfg.auto_start {
        "auto_start=1\r\n"
    } else {
        "auto_start=0\r\n"
    });
    b.push_str(&format!("theme={}\r\n", cfg.theme));
    b.push_str(&format!("ui_lang={}\r\n", cfg.ui_lang));
    b.push_str(if cfg.animations {
        "animations=1\r\n"
    } else {
        "animations=0\r\n"
    });
    b.push_str(if cfg.legacy_prompt_off {
        "legacy_prompt_off=1\r\n"
    } else {
        "legacy_prompt_off=0\r\n"
    });
    b.push_str(if cfg.residue_prompt_off {
        "residue_prompt_off=1\r\n"
    } else {
        "residue_prompt_off=0\r\n"
    });
    b.push_str(&format!("self_migrate_at={}\r\n", cfg.self_migrate_at));
    b.push_str(if cfg.hosts_accel {
        "hosts_accel=1\r\n"
    } else {
        "hosts_accel=0\r\n"
    });
    b.push_str(&format!("hosts_accel_ip={}\r\n", cfg.hosts_accel_ip));
    b.push_str(&format!("hosts_accel_at={}\r\n", cfg.hosts_accel_at));
    b.push_str(&format!("hosts_accel_kbps={}\r\n", cfg.hosts_accel_kbps));
    b.push_str(if cfg.accel_game_update {
        "accel_game_update=1\r\n"
    } else {
        "accel_game_update=0\r\n"
    });
    b.push_str(if cfg.accel_captcha {
        "accel_captcha=1\r\n"
    } else {
        "accel_captcha=0\r\n"
    });
    b.push_str(if cfg.report_usage {
        "report_usage=1\r\n"
    } else {
        "report_usage=0\r\n"
    });
    b.push_str(&format!("active_target={}\r\n", active));
    b.push_str(&format!("custom_live={}\r\n", cfg.custom_live));
    b.push_str(&format!("custom_pts={}\r\n", cfg.custom_pts));
    for id in TARGET_IDS {
        let tc = cfg.target_cfg_ref(id);
        b.push_str(&format!("\r\n[{}]\r\n", id));
        b.push_str(&format!("current_version={}\r\n", tc.current_version));
        b.push_str(&format!("latest_version={}\r\n", tc.latest_version));
        b.push_str(&format!("last_check_at={}\r\n", tc.last_check_at));
        b.push_str(&format!("disabled_mods={}\r\n", tc.disabled_mods));
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let len = b.len();
    match fs::write(path, b) {
        Ok(()) => Ok(()),
        Err(e) => {
            crate::diag::error(
                "config",
                format!("写入配置失败 path={} bytes={len} err={e}", path.display()),
            );
            Err(e)
        }
    }
}

/// 布尔型 ini 值:支持 1/0(也接受 true/false),空值回落默认
fn first_num(v: &str, def: &str) -> String {
    match v.trim().to_lowercase().as_str() {
        "" => def.to_string(),
        "true" | "yes" | "on" => "1".to_string(),
        "false" | "no" | "off" => "0".to_string(),
        other => other.to_string(),
    }
}

fn trim_seps(s: &str) -> &str {
    s.trim().trim_end_matches(['\\', '/'])
}

/// 大小写不敏感字符串比较
pub fn eq_fold(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// 当前本地时间,`YYYY-MM-DD HH:MM:SS`(与 Go 的 "2006-01-02 15:04:05" 一致)
pub fn now_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 当前本地时间,`YYYYMMDD-HHMMSS.mmm`(备份文件命名用)
pub fn now_compact() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S%.3f").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 读失败(如非 UTF-8/被占用)不能静默回默认还等着 save 覆盖用户档案:
    /// 必须先留 .bak。用「文件存在但非 UTF-8」构造 read_to_string 必失败的
    /// 场景(不依赖权限位,Windows 上比只读位可靠)。
    #[test]
    fn load_read_failure_backs_up_original() {
        let dir = std::env::temp_dir().join(format!("trovepal-cfg-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("configure.ini");
        let raw: &[u8] = &[0xFF, 0xFE, 0x00, 0xD8, 0x61];
        fs::write(&p, raw).unwrap();

        let parsed = load(&p); // 返回全默认,但必须已备份原文件
        let _ = parsed;
        let bak = dir.join("configure.ini.bak");
        assert!(bak.exists(), "读失败时应当已把原文件备份成 .bak");
        assert_eq!(fs::read(&bak).unwrap(), raw);

        let _ = fs::remove_dir_all(&dir);
    }

    /// 文件不存在(首次运行)是正常路径:不备份、不留痕,直接默认配置。
    #[test]
    fn load_missing_file_stays_quiet() {
        let dir =
            std::env::temp_dir().join(format!("trovepal-cfg-test-miss-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("configure.ini");

        let parsed = load(&p);
        assert!(
            !dir.join("configure.ini.bak").exists(),
            "缺失文件不应触发备份"
        );

        let _ = fs::remove_dir_all(&dir);
        let _ = parsed;
    }

    fn ids(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// 首启默认值是 SteamLive;只装 Glyph 的机器要收敛到 GlyphLive,
    /// 不能再停在一条不存在的路径上。
    #[test]
    fn ensure_active_target_adopts_first_available() {
        let mut cfg = Config::default();
        assert_eq!(cfg.active_target, "SteamLive");
        assert!(cfg.ensure_active_target(&ids(&["GlyphLive"])));
        assert_eq!(cfg.active_target, "GlyphLive");

        // 已可用时不改
        let mut cfg = Config::default();
        assert!(!cfg.ensure_active_target(&ids(&["SteamLive", "GlyphLive"])));
        assert_eq!(cfg.active_target, "SteamLive");

        // 只有 PTS 也要能落过去
        let mut cfg = Config::default();
        assert!(cfg.ensure_active_target(&ids(&["SteamPTS", "GlyphLive"])));
        assert_eq!(cfg.active_target, "SteamPTS");
    }

    /// 自定义目标:路径已填写但当前不可用(移动盘离线)时保持原选择;
    /// 路径为空说明配置本身是坏的,照常收敛。
    #[test]
    fn ensure_active_target_keeps_explicit_custom_choice() {
        let mut cfg = Config::default();
        cfg.active_target = "CustomLive".to_string();
        cfg.custom_live = r"E:\Trove".to_string();
        assert!(!cfg.ensure_active_target(&ids(&["SteamLive"])));
        assert_eq!(cfg.active_target, "CustomLive");

        let mut cfg = Config::default();
        cfg.active_target = "CustomLive".to_string();
        assert!(cfg.ensure_active_target(&ids(&["SteamLive"])));
        assert_eq!(cfg.active_target, "SteamLive");

        // 自定义目标可用时保持(大小写规范化)
        let mut cfg = Config::default();
        cfg.active_target = "customlive".to_string();
        assert!(cfg.ensure_active_target(&ids(&["SteamLive", "CustomLive"])));
        assert_eq!(cfg.active_target, "CustomLive");
    }

    /// 什么都没探测到时保持原值,首启门会负责引导。
    #[test]
    fn ensure_active_target_no_available_keeps_value() {
        let mut cfg = Config::default();
        assert!(!cfg.ensure_active_target(&[]));
        assert_eq!(cfg.active_target, "SteamLive");
    }

    /// 首启探测到多份安装:不要静默选第一个,交给选择弹窗。
    #[test]
    fn needs_target_choice_when_multiple_and_current_unknown() {
        // 默认 SteamLive 不在列表里 + 两个候选 → 需要选择
        let cfg = Config::default();
        assert!(cfg.needs_target_choice(&ids(&["GlyphLive", "GlyphPTS"])));
        // 当前目标已在列表里 → 不再询问
        assert!(!cfg.needs_target_choice(&ids(&["SteamLive", "GlyphLive"])));
        // 只有一个候选 → 默认选它，不询问
        assert!(!cfg.needs_target_choice(&ids(&["GlyphLive"])));

        // 用户显式填写的自定义目标离线时保持原选择，不弹选择
        let mut cfg = Config::default();
        cfg.active_target = "CustomLive".to_string();
        cfg.custom_live = r"E:\Trove".to_string();
        assert!(!cfg.needs_target_choice(&ids(&["SteamLive", "GlyphLive"])));
    }

    #[test]
    fn github_proxy_roundtrips_and_omits_when_empty() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-cfg-gh-proxy-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("configure.ini");

        let mut cfg = Config::default();
        save(&path, &cfg).expect("save empty github_proxy");
        let raw_empty = fs::read_to_string(&path).expect("read ini");
        assert!(!raw_empty.contains("github_proxy="));

        cfg.github_proxy = "  https://mirror.example.com/  ".to_string();
        save(&path, &cfg).expect("save custom github_proxy");
        let loaded = load(&path);
        assert_eq!(loaded.cfg.github_proxy, "https://mirror.example.com/");

        let _ = fs::remove_dir_all(&dir);
    }
}
