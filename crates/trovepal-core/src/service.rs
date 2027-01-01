//! 服务层：把 `tauri-app` 里那 67 个 `#[tauri::command]` 改写为普通方法。
//!
//! 命令的实质只有三类：读状态、转调域模块、跑后台任务。tauri 的 `State`
//! 参数换成 `&self`，`AppHandle.emit` 换成事件队列（[`Service::drain_events`]），
//! 其余逻辑逐行保留。这样 UI 换任何框架都不影响这一层。
//!
//! 事件队列的用法：UI 在自己的时钟里定期 drain，不要在这里回调 GPUI，
//! 否则后台线程会碰到 UI 上下文。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use crate::modwatch::ModWatch;
use crate::updater::{Hooks, PendingFontChoice, RunMode, State, Updater};
use crate::{
    appdata, config, diag, dialog, game, game_font, game_legacy, gamedir, i18n, legacy_migrate,
};
use crate::{modcatalog, modconfig, modimport, mods, native, tmod};

pub const APP_NAME: &str = "TrovePal Tools";
pub const APP_VERSION: &str = "1.2.2";

/// 后台任务推给 UI 的事件。等价于 tauri 版 `app.emit(...)` 的几个频道。
#[derive(Debug, Clone)]
pub enum Event {
    /// 更新器状态（`state`）
    State(Box<State>),
    /// 发现新汉化版本（`notify.newTranslation`）
    NewVersion(String),
    /// 等待用户确认关闭游戏（`game-confirm`）
    GameConfirm(String),
    /// 模组目录有变化（`mods-changed`），带 target id
    ModsChanged(String),
    /// 仅 Trove.cfg 变化，模组目录和 ModCfgs 未变。
    ModConfigChanged(String),
}

type WakeCallback = Arc<dyn Fn() + Send + Sync>;

pub struct Service {
    updater: Arc<Updater>,
    watch: ModWatch,
    mod_index: Mutex<mods::ModIndex>,
    reset_mod_index: std::sync::atomic::AtomicBool,
    import_gate: Mutex<()>,
    events: Arc<Mutex<Vec<Event>>>,
    wake: Arc<Mutex<Option<WakeCallback>>>,
}

impl Service {
    /// 启动流程：旧数据迁移 → 配置迁移 → i18n → 更新器 → 补录版本 → 同步档案。
    /// 对应 tauri 版 `setup()` 里与窗口无关的那一半。
    pub fn bootstrap() -> Result<Self, String> {
        let t0 = std::time::Instant::now();
        let blog = std::env::var("TROVEPAL_BOOT_LOG").as_deref() == Ok("1");
        let mark = |t: &std::time::Instant, name: &str| {
            if blog {
                eprintln!("[boot] bootstrap.{}: {:?}", name, t.elapsed());
            }
        };
        // 试验版/NSH 原型可用独立互斥名，避免与正式 GPUI 版互相抢单实例。
        let instance = std::env::var("TROVEPAL_SINGLE_INSTANCE")
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Global\\TrovePalTools_SingleInstance".to_string());
        let _ = native::acquire_single_instance(&instance);
        let _ = appdata::migrate_legacy();
        mark(&t0, "migrate_legacy");

        let ini_path = config::path();
        let parsed = config::load(&ini_path);
        let mut cfg = parsed.cfg;
        let (steam_dir, glyph_dir) = gamedir::detect_all_dirs();
        mark(&t0, "detect_all_dirs");
        let mut changed = cfg.migrate_legacy(
            &parsed.legacy_active_platform,
            &parsed.legacy,
            &steam_dir,
            &glyph_dir,
        );
        if cfg.need_seed_mods_profiles() {
            cfg.seed_mods_profiles(&game::serialize_disabled_mods(&game::disabled_mods()));
            changed = true;
        }
        // 首启/配置漂移兜底：默认值是 SteamLive，只装 Glyph 的机器会停在一条
        // 不存在的路径上（界面无选中、模组页空）。只有一个可用目标时直接收敛
        // 并落盘；有多个时交给界面弹「选择游戏目录」，不替用户猜。
        let available = available_target_ids(&cfg);
        let startup_choice = cfg.needs_target_choice(&available);
        if !startup_choice && cfg.ensure_active_target(&available) {
            crate::diag::note(
                "config",
                format!(
                    "active_target 自动收敛为 {}（原目标未探测到）",
                    cfg.active_target
                ),
            );
            changed = true;
        }
        if changed {
            if let Err(e) = config::save(&ini_path, &cfg) {
                diag::error(
                    "bootstrap",
                    format!("保存启动期配置失败 path={} err={e}", ini_path.display()),
                );
            }
        }
        i18n::init(&cfg.ui_lang);
        crate::selfupdate::set_runtime_github_proxy(&cfg.github_proxy);
        mark(&t0, "i18n+config");
        diag::info(
            "bootstrap",
            format!(
                "targets={:?} active={} lang={} ui_lang={} startup_choice={} data={}",
                available,
                cfg.active_target,
                cfg.language,
                cfg.ui_lang,
                startup_choice,
                appdata::dir().to_string_lossy()
            ),
        );

        let events: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
        let wake: Arc<Mutex<Option<WakeCallback>>> = Arc::new(Mutex::new(None));
        let (q_state, q_new, q_confirm) = (
            Arc::clone(&events),
            Arc::clone(&events),
            Arc::clone(&events),
        );
        let (w_state, w_new, w_confirm) = (
            Arc::clone(&wake),
            Arc::clone(&wake),
            Arc::clone(&wake),
        );
        let hooks = Hooks {
            on_state: Box::new(move |st| {
                push_and_wake(&q_state, &w_state, Event::State(Box::new(st.clone())))
            }),
            on_new_version: Box::new(move |v: &str| {
                push_and_wake(&q_new, &w_new, Event::NewVersion(v.to_string()))
            }),
            on_game_confirm: Box::new(move |v: &str| {
                push_and_wake(&q_confirm, &w_confirm, Event::GameConfirm(v.to_string()))
            }),
        };

        let updater = Arc::new(Updater::new(cfg, ini_path, hooks));
        mark(&t0, "updater+watch");

        let q_mods = Arc::clone(&events);
        let w_mods = Arc::clone(&wake);
        let watch = ModWatch::new(Arc::new(move |target: &str| {
            push_and_wake(&q_mods, &w_mods, Event::ModsChanged(target.to_string()))
        }));

        Ok(Self {
            updater,
            watch,
            mod_index: Mutex::new(mods::ModIndex::persistent()),
            reset_mod_index: Default::default(),
            import_gate: Mutex::new(()),
            events,
            wake,
        })
    }

    /// 启动时是否需要让用户在多个游戏目录里选一个（选择弹窗）。
    pub fn startup_target_choice(&self) -> bool {
        let cfg = self.updater.config();
        cfg.needs_target_choice(&available_target_ids(&cfg))
    }

    /// 启动后的重活：补录已安装版本、把游戏改过的 DisabledMods 同步回档案。
    /// 这两步都会扫目录，必须放在窗口出现之后，否则出窗要等 1 秒。
    pub fn warm_up(&self) {
        let (cfg, revision) = self.updater.config_snapshot_with_revision();
        let mut dirs: HashMap<String, String> = HashMap::new();
        for t in gamedir::detect_mod_targets() {
            dirs.insert(t.id, t.dir);
        }
        let live_dir = gamedir::custom_game_dir(&cfg.custom_live, "Live");
        if !live_dir.is_empty() {
            dirs.insert("CustomLive".to_string(), live_dir);
        }
        let pts_dir = gamedir::custom_game_dir(&cfg.custom_pts, "PTS");
        if !pts_dir.is_empty() {
            dirs.insert("CustomPTS".to_string(), pts_dir);
        }
        if let Err(e) = self
            .updater
            .backfill_current_versions_at_revision(&dirs, revision)
        {
            diag::warn("bootstrap", format!("补录已安装汉化版本失败: {e}"));
        }

        let (current_cfg, current_revision) = self.updater.config_snapshot_with_revision();
        if current_cfg.active_target != cfg.active_target {
            diag::warn(
                "mods",
                format!(
                    "跳过启动 DisabledMods 同步: 活跃目标已变化 {} -> {}",
                    cfg.active_target, current_cfg.active_target
                ),
            );
        } else if !cfg.active_target.is_empty() {
            if let Err(e) = self
                .updater
                .sync_target_mods_at_revision(&cfg.active_target, Some(current_revision))
            {
                diag::warn(
                    "mods",
                    format!(
                        "启动同步模组启禁档案失败 target={} err={e}",
                        cfg.active_target
                    ),
                );
            }
        }
    }

    pub fn drain_events(&self) -> Vec<Event> {
        let mut g = self.events.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    }

    /// 注册后台事件入队时的唤醒回调（在释放事件队列锁后触发）。
    pub fn set_wake_callback(&self, cb: WakeCallback) {
        let mut w = self.wake.lock().unwrap_or_else(|e| e.into_inner());
        *w = Some(cb);
    }

    // ---------- 状态 / 配置 ----------

    pub fn state(&self) -> State {
        self.updater.state()
    }

    pub fn config(&self) -> config::Config {
        self.updater.config()
    }

    /// 保存配置。空 ui_lang 视为未变更（防旧快照抹掉界面语言）。
    pub fn save_config(&self, mut cfg: config::Config) -> Result<bool, String> {
        let old = self.updater.config();
        if cfg.ui_lang.trim().is_empty() {
            cfg.ui_lang = old.ui_lang.clone();
        }
        let eff = i18n::set_language(&cfg.ui_lang);
        if eff != cfg.ui_lang {
            cfg.ui_lang = eff;
        }
        let lang_changed = cfg.ui_lang != old.ui_lang;
        if let Err(e) = self.updater.apply_config(cfg.clone()) {
            diag::warn(
                "config",
                format!(
                    "保存配置被拒 target={} -> {} err={e}",
                    old.active_target, cfg.active_target
                ),
            );
            if lang_changed {
                i18n::set_language(&old.ui_lang);
            }
            return Err(e);
        }
        crate::selfupdate::set_runtime_github_proxy(&cfg.github_proxy);
        if old.auto_start != cfg.auto_start {
            if let Err(e) = apply_autostart(cfg.auto_start, true) {
                diag::error(
                    "config",
                    format!("写开机自启注册表失败 enabled={} err={e}", cfg.auto_start),
                );
                return Err(e);
            }
        }
        Ok(lang_changed)
    }

    /// 启动时同步开机自启注册表项。
    /// 调试构建或从 Cargo `target/<profile>` 启动时跳过，避免覆盖正式安装路径。
    pub fn sync_autostart_on_startup(&self) {
        let cfg = self.updater.config();
        let exe = std::env::current_exe()
            .unwrap_or_else(|_| appdata::exe_dir().join(format!("{}.exe", env!("CARGO_PKG_NAME"))));
        if cfg!(debug_assertions) || is_cargo_target_exe(&exe) {
            diag::debug(
                "config",
                format!("跳过启动期开机自启同步（开发构建） exe={}", exe.display()),
            );
            return;
        }
        if let Err(e) = apply_autostart(cfg.auto_start, false) {
            diag::warn(
                "config",
                format!("启动同步开机自启注册表失败 enabled={} err={e}", cfg.auto_start),
            );
        }
        if cfg.auto_start && self.autostart_blocked_by_system() {
            diag::warn(
                "config",
                "开机自启已被 Windows 启动应用或安全软件禁用（Explorer\\StartupApproved\\Run）",
            );
        }
    }

    /// 当前配置已开启开机自启，但被 Windows 启动管理器或安全软件禁用。
    pub fn autostart_blocked_by_system(&self) -> bool {
        if !self.updater.config().auto_start {
            return false;
        }
        let raw = native::read_hkcu_binary(AUTOSTART_APPROVED_KEY, APP_NAME);
        startup_approved_is_disabled(raw.as_deref())
    }

    /// 用户在设置页点击「重新启用」时，重写 Run 项并清除 StartupApproved 禁用标记。
    pub fn repair_autostart(&self) -> Result<(), String> {
        apply_autostart(true, true)?;
        let raw = native::read_hkcu_binary(AUTOSTART_APPROVED_KEY, APP_NAME);
        if startup_approved_is_disabled(raw.as_deref()) {
            return Err(
                "无法解除系统禁用状态，请在 Windows 任务管理器「启动应用」或安全软件中手动启用。"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// Save an explicitly chosen custom Live/PTS game directory and make it
    /// the active target. The UI supplies a directory picked by the user; the
    /// core validates it before changing the persisted configuration.
    pub fn set_custom_target_dir(&self, target_id: &str, dir: &Path) -> Result<String, String> {
        let field = match target_id {
            "CustomLive" => "Live",
            "CustomPTS" => "PTS",
            other => return Err(format!("不支持的自定义游戏目标：{other}")),
        };
        if !dir.is_dir() {
            return Err("所选位置不是可访问的文件夹。".to_string());
        }
        let dir = dir.to_string_lossy().trim().to_string();
        if !gamedir::validate_game_dir(&dir) {
            return Err(
                "所选文件夹内未找到 Trove_x64.exe 或 Trove.exe，请选择实际游戏目录。".to_string(),
            );
        }

        let mut cfg = self.config();
        // A user may pick a directory which the registry already identifies.
        // The target list de-duplicates identical paths, so activate that
        // existing target instead of persisting an invisible Custom* target.
        if let Some(existing) = gamedir::detect_mod_targets()
            .into_iter()
            .find(|target| gamedir::same_path(&target.dir, &dir))
        {
            cfg.active_target = existing.id.clone();
            self.save_config(cfg)?;
            return Ok(existing.id);
        }

        if field == "Live" {
            cfg.custom_live = dir;
        } else {
            cfg.custom_pts = dir;
        }
        cfg.active_target = target_id.to_string();
        self.save_config(cfg)?;
        Ok(target_id.to_string())
    }

    pub fn user_data_dir(&self) -> Result<String, String> {
        appdata::ensure()
            .map(|p| p.to_string_lossy().to_string())
            .map_err(|e| e.to_string())
    }

    /// 统计应用可重建缓存（目录缓存 / 模组索引 / 远程缩略图）占用的磁盘空间。
    pub fn cache_usage(&self) -> appdata::CacheUsage {
        appdata::cache_usage()
    }

    /// 清空磁盘缓存并同步失活内存中的模组索引与目录解析缓存。
    pub fn clear_cache(&self) -> Result<appdata::CacheClearReport, String> {
        let report = appdata::clear_cache()?;
        self.invalidate_mod_index();
        crate::modcatalog::clear_parsed_catalog_cache();
        diag::info(
            "cache",
            format!(
                "清理应用缓存 freed={}B files={} remaining={}B failed={}",
                report.freed_bytes,
                report.freed_files,
                report.remaining_bytes,
                report.failed_entries
            ),
        );
        Ok(report)
    }

    /// 打开路径：目录用 explorer，文件用「在资源管理器中显示」。
    pub fn open_path(&self, raw: &str) -> Result<(), String> {
        let p = raw.trim();
        if p.is_empty() {
            return Err("路径为空".to_string());
        }
        let path = Path::new(p);
        if !path.is_absolute() {
            return Err(format!("不是绝对路径: {p}"));
        }
        let md = std::fs::metadata(path).map_err(|_| format!("路径不存在: {p}"))?;
        if md.is_dir() {
            native::open_dir(path).map_err(|e| e.to_string())
        } else {
            native::reveal_file(path).map_err(|e| e.to_string())
        }
    }

    /// 用系统默认程序直接打开文件（等同双击），用于「打开日志」这类要先看内容的入口。
    /// 与 [`Service::open_path`] 的区别：后者对文件是「在资源管理器中定位选中」。
    pub fn open_file(&self, raw: &str) -> Result<(), String> {
        let p = raw.trim();
        if p.is_empty() {
            return Err("路径为空".to_string());
        }
        let path = Path::new(p);
        if !path.is_absolute() {
            return Err(format!("不是绝对路径: {p}"));
        }
        let md = std::fs::metadata(path).map_err(|_| format!("路径不存在: {p}"))?;
        if md.is_dir() {
            return native::open_dir(path).map_err(|e| e.to_string());
        }
        native::open_with_default(path).map_err(|e| {
            diag::error("open", format!("默认程序打开文件失败 path={p} err={e}"));
            format!("打开文件失败: {e}")
        })
    }

    pub fn open_external(&self, url: &str) -> Result<(), String> {
        let u = url.trim();
        if !u.starts_with("http://") && !u.starts_with("https://") {
            return Err("仅支持 http/https 链接".to_string());
        }
        native::open_url(u).map_err(|e| e.to_string())
    }

    pub fn open_langs_dir(&self) -> Result<(), String> {
        let dir = i18n::dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        native::open_dir(&dir).map_err(|e| e.to_string())
    }

    pub fn is_elevated(&self) -> bool {
        native::is_elevated()
    }

    // ---------- 游戏目录 / 目标 ----------

    pub fn game_dir(&self) -> Result<String, String> {
        let cfg = self.updater.config();
        let (dir, _via) =
            gamedir::resolve_target_dir(&cfg.active_target, &cfg.custom_live, &cfg.custom_pts)?;
        Ok(dir)
    }

    pub fn mod_targets(&self) -> Vec<gamedir::ModTarget> {
        build_mod_targets(&self.updater.config())
    }

    pub fn mod_dir(&self, target_id: &str) -> Result<String, String> {
        self.mod_targets()
            .into_iter()
            .find(|t| t.id == target_id)
            .map(|t| t.dir)
            .ok_or_else(|| format!("未检测到模组目标 {target_id}"))
    }

    pub fn game_running(&self) -> bool {
        gamedir::is_game_running()
    }

    pub fn close_game(&self) -> bool {
        gamedir::kill_game()
    }

    pub fn running_game(&self) -> Option<(String, String)> {
        let dir = gamedir::running_game_dir()?;
        let id = self
            .mod_targets()
            .into_iter()
            .find(|t| gamedir::same_path(&t.dir, &dir))
            .map(|t| t.id)
            .unwrap_or_default();
        Some((dir, id))
    }

    // ---------- 语言包 ----------

    pub fn languages(&self) -> Result<Vec<game::LangInfo>, String> {
        let dir = self.game_dir()?;
        game::scan_languages(&dir)
    }

    pub fn set_language(&self, name: &str) -> Result<(), String> {
        if gamedir::is_game_running() {
            return Err(i18n::t("err.gameRunningNeedClose"));
        }
        let game_dir = self.game_dir()?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&game_dir))?;
        game::set_language(name)
    }

    pub fn delete_empty_language(&self, name: &str) -> Result<(), String> {
        let dir = self.game_dir()?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        game::delete_empty_language(&dir, name)
    }

    // ---------- 字体 ----------

    pub fn font_dir(&self) -> PathBuf {
        match appdata::ensure() {
            Ok(d) => d.join("font"),
            Err(_) => appdata::exe_dir().join("font"),
        }
    }

    pub fn fonts(&self) -> Result<FontSnapshot, String> {
        let game_dir = self.game_dir()?;
        let language = self.updater.config().language;
        let game_font = game_font::resolve_game_font_file(&game_dir, &language);
        let dir = self.font_dir();
        let local = game_font::list_local_fonts(&dir, &game_font)?;
        Ok(FontSnapshot {
            built_in: game_font::built_in_fonts(),
            local,
            current: game_font::current_font_label(&dir, &game_font),
        })
    }

    pub fn activate_font(&self, file: &str) -> Result<(), String> {
        if gamedir::is_game_running() {
            return Err(i18n::t("err.gameRunningNeedClose"));
        }
        let game_dir = self.game_dir()?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&game_dir))?;
        let language = self.updater.config().language;
        let game_font = game_font::resolve_game_font_file(&game_dir, &language);
        let res = game_font::activate_font(&self.font_dir(), &game_font, file);
        if let Err(e) = &res {
            diag::error(
                "font",
                format!(
                    "启用字体失败 file={file} font_dir={} game_font={} err={e}",
                    self.font_dir().display(),
                    game_font.display()
                ),
            );
        }
        res
    }

    pub fn delete_font(&self, file: &str) -> Result<(), String> {
        let game_dir = self.game_dir()?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&game_dir))?;
        let language = self.updater.config().language;
        let game_font = game_font::resolve_game_font_file(&game_dir, &language);
        let res = game_font::delete_font(&self.font_dir(), &game_font, file);
        if let Err(e) = &res {
            diag::error("font", format!("删除字体失败 file={file} err={e}"));
        }
        res
    }

    pub fn download_font(&self, file: &str) -> Result<(), String> {
        let dir = self.font_dir();
        let bf = game_font::built_in_fonts()
            .into_iter()
            .find(|b| b.file == file)
            .ok_or_else(|| format!("未知内置字体: {file}"))?;
        std::fs::create_dir_all(&dir).map_err(|e| {
            diag::error(
                "font",
                format!("创建字体目录失败 dir={} err={e}", dir.display()),
            );
            e.to_string()
        })?;
        let dest = dir.join(&bf.file);
        let tmp = dir.join(format!("{}.part", bf.file));
        diag::info(
            "font",
            format!(
                "下载内置字体 file={} url={}",
                bf.file,
                diag::redact_url(&bf.url)
            ),
        );
        match self.updater.client().download(&bf.url, &tmp, 0, None) {
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                diag::error("font", format!("下载字体失败 file={} err={e}", bf.file));
                Err(e)
            }
            Ok(sha) => {
                if !sha.eq_ignore_ascii_case(&bf.sha256) {
                    let _ = std::fs::remove_file(&tmp);
                    diag::error(
                        "font",
                        format!(
                            "字体摘要不符 file={} got={} want={}",
                            bf.file, sha, bf.sha256
                        ),
                    );
                    return Err(format!(
                        "{} (got {sha}, want {})",
                        i18n::t("err.fontShaMismatch"),
                        bf.sha256
                    ));
                }
                std::fs::rename(&tmp, &dest).map_err(|e| {
                    diag::error(
                        "font",
                        format!(
                            "字体落位失败 src={} dst={} err={e}",
                            tmp.display(),
                            dest.display()
                        ),
                    );
                    e.to_string()
                })
            }
        }
    }

    pub fn import_font_path(&self, src_path: &str) -> Result<String, String> {
        let src = Path::new(src_path);
        let name = src
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .ok_or("无法读取文件名")?;
        let data = std::fs::read(src).map_err(|e| {
            diag::error("font", format!("读取待导入字体失败 src={src_path} err={e}"));
            e.to_string()
        })?;
        let res = game_font::save_font_bytes(&self.font_dir(), &name, &data, "");
        if let Err(e) = &res {
            diag::error(
                "font",
                format!("保存导入字体失败 file={name} src={src_path} err={e}"),
            );
        }
        res?;
        Ok(name)
    }

    /// 字体导入对话框（对齐 mygo `ImportFont`）。
    /// 对话框是模态阻塞调用，UI 层必须放在后台任务里跑；取消返回 None。
    pub fn import_font_dialog(&self) -> Result<Option<String>, String> {
        let src = dialog::open_file(
            &i18n::t("dlg.importFontTitle"),
            &[
                (&i18n::t("dlg.fontFilter"), "*.ttf"),
                (&i18n::t("dlg.allFiles"), "*.*"),
            ],
        )?;
        let Some(src) = src else { return Ok(None) };
        self.import_font_path(&src).map(Some)
    }

    /// 读字体库 ttf 的原始字节(注册进文本系统/预览族名识别用)。
    /// 过去的 `font_data` 走 b64 往返是 tauri IPC 遗留,进程内调用纯属浪费。
    pub fn font_bytes(&self, file: &str) -> Result<Vec<u8>, String> {
        if file.is_empty() || file.contains("..") || file.contains('/') || file.contains('\\') {
            return Err("非法字体文件名".to_string());
        }
        std::fs::read(self.font_dir().join(file)).map_err(|e| e.to_string())
    }

    pub fn pending_font_choice(&self) -> Option<PendingFontChoice> {
        crate::updater::load_pending_font_choice()
    }

    pub fn resolve_font_choice(&self, file: &str) -> Result<(), String> {
        let choice = crate::updater::load_pending_font_choice().ok_or("没有待选择的字体")?;
        let valid = choice.candidates.iter().any(|c| c.file == file);
        if !valid || file.contains('/') || file.contains('\\') || file.contains("..") {
            return Err("字体不在候选列表内".to_string());
        }
        let src = Path::new(&choice.lang_dir).join(file);
        let dst = Path::new(&choice.lang_dir).join(&choice.declared);
        if dst.exists() {
            let _ = crate::updater::clear_pending_font_choice();
            return Ok(());
        }
        std::fs::rename(&src, &dst).map_err(|e| format!("字体改名失败: {e}"))?;
        crate::updater::clear_pending_font_choice()
    }

    // ---------- 模组 ----------

    /// 手动刷新可绕过时间戳缓存。UI 线程只发信号，不等待后台扫描锁。
    pub fn invalidate_mod_index(&self) {
        self.reset_mod_index.store(true, Ordering::Release);
    }

    fn mod_index(&self) -> std::sync::MutexGuard<'_, mods::ModIndex> {
        let mut index = self.mod_index.lock().unwrap_or_else(|e| e.into_inner());
        if self.reset_mod_index.swap(false, Ordering::AcqRel) {
            index.invalidate();
        }
        index
    }

    pub fn list_mods(&self, target_id: &str) -> Result<Vec<mods::Mod>, String> {
        let dir = self.mod_dir(target_id)?;
        let mut list = self.mod_index().scan(&dir)?;
        if let Some(cfg_dir) = game::mod_cfgs_dir() {
            mods::mark_configs(&mut list, &cfg_dir);
        }
        Ok(list)
    }

    /// 把某目标的启禁档案重新写回 Trove.cfg(模组页临时查看后恢复现场用)。
    pub fn resync_mod_profile(&self, target_id: &str) -> Result<(), String> {
        self.updater.sync_target_mods(target_id)
    }

    pub fn toggle_mod(
        &self,
        target_id: &str,
        file_name: &str,
        enable: bool,
        known: &[mods::EnabledMeta],
    ) -> Result<(), String> {
        if gamedir::is_game_running() {
            return Err(i18n::t("err.modsGameRunning"));
        }
        let dir = self.mod_dir(target_id)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        // 文件存在性在这里把关:set_enabled 不再自行扫描(见 mods::EnabledMeta)。
        // mod_dir 返回的是游戏根目录,mods 子目录与 mods::scan 同源拼接。
        if !Path::new(&dir)
            .join("mods")
            .join(format!("{file_name}.tmod"))
            .exists()
        {
            return Err(format!("未找到模组 {file_name}"));
        }
        mods::set_enabled(file_name, enable, known)?;
        self.updater.sync_target_mods(target_id)
    }

    pub fn delete_mod(&self, target_id: &str, file_name: &str) -> Result<(), String> {
        let dir = self.mod_dir(target_id)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        mods::delete_file(&dir, file_name)?;
        let cfg = self.updater.config();
        if !cfg.active_target.eq_ignore_ascii_case(target_id) {
            return Ok(());
        }
        let mut disabled = game::disabled_mods();
        let before = disabled.len();
        disabled.retain(|k, _| !k.eq_ignore_ascii_case(file_name.trim()));
        if disabled.len() == before {
            return Ok(());
        }
        if game::set_disabled_mods(&disabled).is_ok() {
            let _ = self.updater.sync_target_mods(target_id);
        }
        Ok(())
    }

    /// 缩略图：tmod 内嵌预览图，交给 UI 自行解码。
    pub fn mod_preview(&self, target_id: &str, file_name: &str) -> Result<Vec<u8>, String> {
        tmod::preview_bytes(&self.mod_preview_path(target_id, file_name)?)
    }

    /// 缩略图与预览共用同一个已校验的本地文件路径。
    pub fn mod_preview_path(&self, target_id: &str, file_name: &str) -> Result<PathBuf, String> {
        if file_name.is_empty()
            || file_name.contains("..")
            || file_name.contains('/')
            || file_name.contains('\\')
        {
            return Err("非法模组文件名".to_string());
        }
        let dir = self.mod_dir(target_id)?;
        Ok(Path::new(&dir).join("mods").join(format!("{file_name}.tmod")))
    }

    /// 目录页安装态探测第一步:`{模组名 -> 内容哈希}`(流式读头部,毫秒级)。
    pub fn mod_content_hashes(&self, target_id: &str) -> Result<HashMap<String, String>, String> {
        let dir = self.mod_dir(target_id)?;
        self.mod_index().hashes(&dir)
    }

    pub fn open_mods_dir(&self, target_id: &str) -> Result<(), String> {
        let dir = self.mod_dir(target_id)?;
        let mods_dir = Path::new(&dir).join("mods");
        let target = if mods_dir.is_dir() {
            mods_dir
        } else {
            PathBuf::from(&dir)
        };
        native::open_dir(&target).map_err(|e| e.to_string())
    }

    pub fn open_mod_cfgs_dir(&self) -> Result<(), String> {
        let dir = game::mod_cfgs_dir().ok_or("无法定位 %APPDATA%\\Trove\\ModCfgs")?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        native::open_dir(&dir).map_err(|e| e.to_string())
    }

    pub fn import_tmod_path(
        &self,
        target_id: &str,
        src_path: &str,
    ) -> Result<modimport::TmodImportResult, String> {
        let dir = self.mod_dir(target_id)?;
        let _import_guard = self.import_gate.lock().unwrap_or_else(|e| e.into_inner());
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        let res = modimport::import_path(&dir, Path::new(src_path));
        if let Err(e) = &res {
            diag::error(
                "import",
                format!("导入模组失败 target={target_id} src={src_path} err={e}"),
            );
        }
        res
    }

    /// 从 Trovesaurus 下载一个模组文件并导入目标 `mods` 目录。
    /// 临时文件无论导入成败都会删除；同名模组已存在时由 modimport 拒绝覆盖。
    /// `replace_stem` = 要被本次更新替换的旧副本(更新按钮路径):
    /// 走 `mods::replace_import` 改名让位事务,导入失败自动回滚。
    pub fn download_catalog_mod(
        &self,
        target_id: &str,
        mod_id: &str,
        file: &modcatalog::CatalogFile,
        replace_stem: Option<&str>,
    ) -> Result<modimport::TmodImportResult, String> {
        let control = modcatalog::CatalogDownloadControl::new();
        self.download_catalog_mod_cancellable(target_id, mod_id, file, replace_stem, &control)?
            .ok_or_else(|| "下载已取消".to_string())
    }

    /// 下载 `.zip` 模组并暂存到应用数据目录（不自动导入游戏目录）。
    pub fn download_catalog_zip_with_progress(
        &self,
        mod_id: &str,
        name: &str,
        file: &modcatalog::CatalogFile,
        control: &modcatalog::CatalogDownloadControl,
        on_progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
    ) -> Result<Option<PathBuf>, String> {
        diag::info(
            "mod-download",
            format!(
                "开始下载暂存 zip mod={mod_id} file={} name={name}",
                file.file_id
            ),
        );
        let res = modcatalog::save_zip_to_data_dir_with_progress(
            mod_id,
            name,
            file,
            control,
            on_progress,
        );
        control.finish();
        res
    }

    /// Cancellable catalog download. Cancellation is accepted through the
    /// temporary-file download and rejected atomically once import starts.
    pub fn download_catalog_mod_cancellable(
        &self,
        target_id: &str,
        mod_id: &str,
        file: &modcatalog::CatalogFile,
        replace_stem: Option<&str>,
        control: &modcatalog::CatalogDownloadControl,
    ) -> Result<Option<modimport::TmodImportResult>, String> {
        self.download_catalog_mod_with_progress(
            target_id,
            mod_id,
            file,
            replace_stem,
            control,
            None,
        )
    }

    /// 带字节进度回调的目录模组下载并导入。
    pub fn download_catalog_mod_with_progress(
        &self,
        target_id: &str,
        mod_id: &str,
        file: &modcatalog::CatalogFile,
        replace_stem: Option<&str>,
        control: &modcatalog::CatalogDownloadControl,
        on_progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
    ) -> Result<Option<modimport::TmodImportResult>, String> {
        if control.is_cancelled() {
            control.finish();
            return Ok(None);
        }
        let dir = match self.mod_dir(target_id) {
            Ok(dir) => dir,
            Err(err) => {
                control.finish();
                return Err(err);
            }
        };
        diag::info(
            "mod-download",
            format!(
                "开始下载 target={target_id} mod={mod_id} file={} format={} replace={:?}",
                file.file_id, file.format, replace_stem
            ),
        );
        let tmp =
            match modcatalog::download_to_temp_with_progress(mod_id, file, control, on_progress) {
                Ok(Some(tmp)) => tmp,
                Ok(None) => {
                    control.finish();
                    return Ok(None);
                }
                Err(err) => {
                    control.finish();
                    return Err(err);
                }
            };
        if !control.begin_import() {
            let _ = std::fs::remove_file(&tmp);
            control.finish();
            return Ok(None);
        }
        let _import_guard = self.import_gate.lock().unwrap_or_else(|e| e.into_inner());
        let _write_lock = match crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))
        {
            Ok(lock) => lock,
            Err(err) => {
                let _ = std::fs::remove_file(&tmp);
                control.finish();
                return Err(err);
            }
        };
        let res = match replace_stem {
            Some(stem) => mods::replace_import(&dir, stem, || modimport::import_path(&dir, &tmp)),
            None => modimport::import_path(&dir, &tmp),
        };
        if replace_stem.is_some() {
            self.invalidate_mod_index();
        }
        let _ = std::fs::remove_file(&tmp);
        control.finish();
        match &res {
            Err(e) => diag::error(
                "mod-download",
                format!("下载后导入失败 target={target_id} mod={mod_id} err={e}"),
            ),
            Ok(r) if !r.errors.is_empty() => diag::warn(
                "mod-download",
                format!(
                    "批量导入部分失败 target={target_id} mod={mod_id} failed={} errors={:?}",
                    r.failed.len(),
                    r.errors
                ),
            ),
            Ok(_) => diag::info(
                "mod-download",
                format!("下载并导入成功 target={target_id} mod={mod_id}"),
            ),
        }
        res.map(Some)
    }

    /// 模组导入对话框（对齐 mygo `ImportTmod`：14 种后缀过滤器）。
    /// 对话框是模态阻塞调用，UI 层必须放在后台任务里跑；取消返回 None。
    pub fn import_tmod_dialog(
        &self,
        target_id: &str,
    ) -> Result<Option<modimport::TmodImportResult>, String> {
        let src = dialog::open_file(
            &i18n::t("dlg.importModTitle"),
            &[
                (
                    &i18n::t("dlg.modFilter"),
                    "*.tmod;*.cfg;*.zip;*.7z;*.rar;*.tar;*.tar.gz;*.tgz;*.tar.bz2;*.tbz2;*.tar.xz;*.txz;*.tar.zst;*.tzst",
                ),
                (&i18n::t("dlg.allFiles"), "*.*"),
            ],
        )?;
        let Some(src) = src else { return Ok(None) };
        self.import_tmod_path(target_id, &src).map(Some)
    }

    // ---------- 模组配置 ----------

    pub fn mod_config(
        &self,
        target_id: &str,
        file_name: &str,
    ) -> Result<modconfig::ModConfigInfo, String> {
        let dir = self.mod_dir(target_id)?;
        modconfig::get(Path::new(&dir), file_name)
    }

    pub fn save_mod_config(
        &self,
        target_id: &str,
        file_name: &str,
        content: &str,
    ) -> Result<(), String> {
        let dir = self.mod_dir(target_id)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        modconfig::save(Path::new(&dir), file_name, content)
    }

    pub fn open_mod_config_file(&self, target_id: &str, file_name: &str) -> Result<(), String> {
        let dir = self.mod_dir(target_id)?;
        modconfig::open_file(Path::new(&dir), file_name)
    }

    pub fn create_mod_config(&self, target_id: &str, file_name: &str) -> Result<(), String> {
        let dir = self.mod_dir(target_id)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        modconfig::create(Path::new(&dir), file_name)
    }

    pub fn delete_mod_config(&self, target_id: &str, file_name: &str) -> Result<(), String> {
        let dir = self.mod_dir(target_id)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        modconfig::delete(Path::new(&dir), file_name)
    }

    pub fn backup_mod_config(
        &self,
        target_id: &str,
        file_name: &str,
    ) -> Result<modconfig::ModCfgBackup, String> {
        let dir = self.mod_dir(target_id)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        modconfig::backup(Path::new(&dir), file_name)
    }

    pub fn list_mod_cfg_backups(
        &self,
        target_id: &str,
        file_name: &str,
    ) -> Result<Vec<modconfig::ModCfgBackup>, String> {
        let dir = self.mod_dir(target_id)?;
        modconfig::list_backups(Path::new(&dir), file_name)
    }

    pub fn restore_mod_cfg_backup(
        &self,
        target_id: &str,
        file_name: &str,
        backup_id: &str,
    ) -> Result<(), String> {
        let dir = self.mod_dir(target_id)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        modconfig::restore_backup(Path::new(&dir), file_name, backup_id)
    }

    pub fn delete_mod_cfg_backup(
        &self,
        target_id: &str,
        file_name: &str,
        backup_id: &str,
    ) -> Result<(), String> {
        let dir = self.mod_dir(target_id)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&dir))?;
        modconfig::delete_backup(Path::new(&dir), file_name, backup_id)
    }

    // ---------- 文件监听 ----------

    pub fn start_mods_watch(&self, target_id: &str) -> Result<(), String> {
        let mods_dir = self.mod_dir(target_id)?;
        let mut dirs = vec![PathBuf::from(&mods_dir).join("mods")];
        let config = game::trove_cfg_path().map(|path| {
            let events = Arc::clone(&self.events);
            let wake = Arc::clone(&self.wake);
            crate::modwatch::ConfigWatch {
                path,
                emit: Arc::new(move |target| {
                    push_and_wake(&events, &wake, Event::ModConfigChanged(target.to_string()))
                }),
            }
        });
        if let Some(d) = game::mod_cfgs_dir() {
            dirs.push(d);
        }
        diag::info(
            "watch",
            format!(
                "启动文件监听 target={target_id} dirs={:?}",
                dirs.iter()
                    .map(|d| d.display().to_string())
                    .collect::<Vec<_>>()
            ),
        );
        self.watch.start_with_config(target_id, dirs, config);
        Ok(())
    }

    pub fn stop_mods_watch(&self) {
        self.watch.stop();
    }

    pub fn suspend_mods_watch(&self) {
        self.watch.suspend();
    }

    pub fn resume_mods_watch(&self) {
        self.watch.resume();
    }

    // ---------- 更新流程 ----------

    pub fn check_now(&self) -> crate::updater::Outcome {
        self.updater.check_now()
    }

    pub fn run_once(&self, mode: RunMode) -> crate::updater::Outcome {
        self.updater.run_once(mode)
    }

    pub fn confirm_game_closed(&self) {
        self.updater.confirm_game_closed();
    }

    pub fn cancel_update(&self) {
        self.updater.cancel_update();
    }

    pub fn start_auto_check(&self) {
        self.updater.start_auto_check();
    }

    pub fn ensure_checked(&self) {
        let up = Arc::clone(&self.updater);
        std::thread::spawn(move || up.ensure_checked());
    }

    // ---------- 旧版迁移 ----------

    pub fn detect_legacy_install(&self) -> Vec<legacy_migrate::LegacyInstall> {
        legacy_migrate::detect()
    }

    /// 一次扫描同时取异处旧版与直升残留(注册表枚举 ~150ms,别扫两遍)
    pub fn legacy_probe(
        &self,
    ) -> (
        Vec<legacy_migrate::LegacyInstall>,
        Option<legacy_migrate::LegacyResidue>,
    ) {
        legacy_migrate::detect_split()
    }

    /// 清理直升残留:删旧卸载注册表条目/旧卸载器文件/旧自启值(不跑卸载器)
    pub fn cleanup_legacy_residue(
        &self,
        res: &legacy_migrate::LegacyResidue,
    ) -> Result<String, String> {
        legacy_migrate::cleanup_residue(res)
    }

    /// 首跑自迁移:下载与本版本一致的 Setup 静默安装归位。
    /// Ok = 已交棒给迁移辅助进程(本进程即将被 Setup 杀掉);Err = 未发起,回退弹窗。
    pub fn run_self_migration(&self, base_url: &str) -> Result<(), String> {
        crate::selfmigrate::orchestrate(base_url, crate::service::APP_VERSION)
    }

    /// 重装式更新(policy.mode = reinstall):下载目标版本 Setup 静默重装,
    /// Setup 杀掉本进程并重装,辅助进程拉起新版。
    pub fn run_reinstall_update(
        &self,
        base_url: &str,
        expected_version: &str,
    ) -> Result<(), String> {
        crate::selfmigrate::orchestrate(base_url, expected_version)
    }

    /// 标记自迁移发起时间(锁内直改内部 cfg,不经 shell 快照,防旧快照保存被拒)
    pub fn mark_self_migrated(&self, ts: i64) -> Result<(), String> {
        self.updater.mark_self_migrated(ts)
    }

    pub fn uninstall_legacy_install(&self, dir: &str) -> Result<String, String> {
        let target = legacy_migrate::detect()
            .into_iter()
            .find(|i| appdata::same_path(Path::new(&i.dir), Path::new(dir)))
            .ok_or_else(|| "未找到该旧版安装记录".to_string())?;
        legacy_migrate::uninstall(&target)
    }

    pub fn legacy_iss_installs(&self) -> Vec<game_legacy::LegacyISSInstall> {
        game_legacy::find_legacy_iss_installs()
    }

    pub fn uninstall_legacy_iss(
        &self,
        id: &str,
    ) -> Result<game_legacy::LegacyUninstallResult, String> {
        let data_dir = appdata::ensure().map_err(|e| e.to_string())?;
        let cfg = self.updater.config();
        let install = game_legacy::find_legacy_iss_installs()
            .into_iter()
            .find(|i| i.id == id);
        let mut matched = false;
        if let Some(inst) = &install {
            if !inst.install_location.is_empty() {
                if let Ok((dir, _)) = gamedir::resolve_target_dir(
                    &cfg.active_target,
                    &cfg.custom_live,
                    &cfg.custom_pts,
                ) {
                    matched = gamedir::same_path(&dir, &inst.install_location);
                }
            }
        }
        let mut result = game_legacy::uninstall_legacy_iss(id, &data_dir.join("legacy-backups"))?;
        if matched && !result.version.trim().is_empty() {
            self.updater
                .set_current_version(&result.version)
                .map_err(|e| format!("旧版已卸载,但记录版本失败: {e}"))?;
            result.version_recorded = true;
            self.updater.spawn_run(RunMode::Check);
        }
        Ok(result)
    }
}

/// 字体区快照（对应 tauri 版的 `FontState` DTO）。
#[derive(Clone)]
pub struct FontSnapshot {
    pub built_in: Vec<game_font::BuiltInFont>,
    pub local: Vec<game_font::LocalFont>,
    pub current: String,
}

fn push_and_wake(
    q: &Arc<Mutex<Vec<Event>>>,
    wake: &Arc<Mutex<Option<WakeCallback>>>,
    ev: Event,
) {
    push(q, ev);
    let cb = wake.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(cb) = cb {
        cb();
    }
}

fn push(q: &Arc<Mutex<Vec<Event>>>, ev: Event) {
    let mut g = q.lock().unwrap_or_else(|e| e.into_inner());
    match &ev {
        // 状态事件只需要最新一条，避免后台高频刷新把队列撑大
        Event::State(_) => g.retain(|e| !matches!(e, Event::State(_))),
        // 完整目录变更覆盖同目标的配置变更与重复通知
        Event::ModsChanged(target) => g.retain(|e| match e {
            Event::ModsChanged(t) | Event::ModConfigChanged(t) => !t.eq_ignore_ascii_case(target),
            _ => true,
        }),
        Event::ModConfigChanged(target) => {
            if g.iter().any(|e| {
                matches!(e, Event::ModsChanged(t) if t.eq_ignore_ascii_case(target))
            }) {
                return;
            }
            g.retain(|e| {
                !matches!(e, Event::ModConfigChanged(t) if t.eq_ignore_ascii_case(target))
            });
        }
        _ => {}
    }
    g.push(ev);
}

/// 目标目录清单：注册表探测的 4 个目标 + 配置里的自定义根，按目录去重。
/// `Service::mod_targets`（界面用）与启动期目标收敛共用，保证「可用目标」
/// 和界面看到的 tab 完全一致——同一目录被自定义重复填写时，自定义项会被去重掉。
fn build_mod_targets(cfg: &config::Config) -> Vec<gamedir::ModTarget> {
    let mut out = gamedir::detect_mod_targets();
    let mut seen: Vec<String> = out
        .iter()
        .map(|t| t.dir.to_lowercase().replace('/', "\\"))
        .collect();
    let mut add = |id: &str, variant: &str, raw: &str| {
        let dir = gamedir::custom_game_dir(raw, variant);
        if dir.is_empty() {
            return;
        }
        let key = dir.to_lowercase().replace('/', "\\");
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
        out.push(gamedir::ModTarget {
            id: id.to_string(),
            platform: gamedir::PLATFORM_CUSTOM.to_string(),
            variant: variant.to_string(),
            dir,
        });
    };
    add("CustomLive", "Live", &cfg.custom_live);
    add("CustomPTS", "PTS", &cfg.custom_pts);
    out
}

/// 已探测到的目标 id，按偏好顺序（Steam Live → Steam PTS → Glyph Live →
/// Glyph PTS → 自定义 Live → 自定义 PTS）。与 [`Service::mod_targets`] 同一份
/// 清单，供启动期目标收敛使用。
fn available_target_ids(cfg: &config::Config) -> Vec<String> {
    build_mod_targets(cfg).into_iter().map(|t| t.id).collect()
}

const AUTOSTART_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_APPROVED_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const LEGACY_AUTOSTART_VALUE: &str = "trovepal-tools";

fn startup_approved_is_disabled(raw: Option<&[u8]>) -> bool {
    raw.and_then(|b| b.first()).is_some_and(|b| b & 1 == 1)
}

fn is_cargo_target_exe(exe: &Path) -> bool {
    let Some(profile_dir) = exe.parent() else {
        return false;
    };
    let Some(profile_name) = profile_dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let is_profile = ["debug", "release", "fast", "fast-o2", "deps"]
        .iter()
        .any(|p| profile_name.eq_ignore_ascii_case(p));
    if !is_profile {
        return false;
    }
    profile_dir
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("target"))
}

fn apply_autostart(enabled: bool, clear_system_block: bool) -> Result<(), String> {
    let exe = std::env::current_exe()
        .unwrap_or_else(|_| appdata::exe_dir().join(format!("{}.exe", env!("CARGO_PKG_NAME"))));
    if enabled {
        let cmd = format!("\"{}\" --tray", exe.to_string_lossy());
        native::write_hkcu_string(AUTOSTART_KEY, Some(APP_NAME), &cmd).map_err(|e| e.to_string())?;
        let _ = native::delete_hkcu_value(AUTOSTART_KEY, LEGACY_AUTOSTART_VALUE);
        if clear_system_block {
            native::delete_hkcu_value(AUTOSTART_APPROVED_KEY, APP_NAME)
                .map_err(|e| e.to_string())?;
            let _ = native::delete_hkcu_value(AUTOSTART_APPROVED_KEY, LEGACY_AUTOSTART_VALUE);
        }
        Ok(())
    } else {
        native::delete_hkcu_value(AUTOSTART_KEY, APP_NAME).map_err(|e| e.to_string())?;
        let _ = native::delete_hkcu_value(AUTOSTART_APPROVED_KEY, APP_NAME);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_approved_odd_first_byte_means_disabled() {
        assert!(!startup_approved_is_disabled(None));
        assert!(!startup_approved_is_disabled(Some(&[])));
        assert!(!startup_approved_is_disabled(Some(&[0x02, 0x00])));
        assert!(!startup_approved_is_disabled(Some(&[0x06, 0x00])));
        assert!(startup_approved_is_disabled(Some(&[0x01, 0x00])));
        assert!(startup_approved_is_disabled(Some(&[0x03, 0x00])));
    }

    #[test]
    fn detects_cargo_target_executables() {
        assert!(is_cargo_target_exe(Path::new(
            r"D:\repo\gpui-app\target\debug\TrovePalTools.exe"
        )));
        assert!(is_cargo_target_exe(Path::new(
            r"D:\repo\gpui-app\target\fast\TrovePalTools.exe"
        )));
        assert!(is_cargo_target_exe(Path::new(
            r"D:\repo\gpui-app\target\release\TrovePalTools.exe"
        )));
        assert!(!is_cargo_target_exe(Path::new(
            r"C:\Users\u\AppData\Local\Programs\TrovePalTools\TrovePal Tools.exe"
        )));
    }

    #[test]
    fn push_coalesces_mod_watch_and_state_events() {
        let queue = Arc::new(Mutex::new(Vec::new()));
        push(&queue, Event::ModConfigChanged("Live".into()));
        push(&queue, Event::ModConfigChanged("live".into()));
        push(&queue, Event::ModsChanged("LIVE".into()));
        push(&queue, Event::ModConfigChanged("live".into()));
        push(&queue, Event::ModConfigChanged("PTS".into()));
        push(&queue, Event::State(Box::default()));
        push(&queue, Event::State(Box::default()));

        let drained = std::mem::take(&mut *queue.lock().unwrap());
        assert_eq!(drained.len(), 3);
        assert!(matches!(&drained[0], Event::ModsChanged(t) if t == "LIVE"));
        assert!(matches!(&drained[1], Event::ModConfigChanged(t) if t == "PTS"));
        assert!(matches!(&drained[2], Event::State(_)));
    }

    #[test]
    fn import_gate_serializes_in_process_target_write_locks() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-import-gate-{}-{}",
            std::process::id(),
            crate::util::nonce32()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let gate = Arc::new(Mutex::new(()));
        let mut workers = Vec::new();
        for _ in 0..2 {
            let dir = dir.clone();
            let gate = Arc::clone(&gate);
            workers.push(std::thread::spawn(move || {
                let _import_guard = gate.lock().unwrap_or_else(|e| e.into_inner());
                let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(&dir)?;
                std::thread::sleep(std::time::Duration::from_millis(30));
                Ok::<(), String>(())
            }));
        }
        for worker in workers {
            assert!(worker.join().unwrap().is_ok());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
