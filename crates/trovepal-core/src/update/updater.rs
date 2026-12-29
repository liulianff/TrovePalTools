//! 更新调度器。
//!
//! 流程(直装版,不走安装器 EXE):
//! 轮询 / 进程翻转 / 手动 → 签名查版本 → 有新版发系统通知 → 游戏运行中则弹窗确认
//! (用户关闭游戏后才继续,取消/超时则不更新)→ 探测游戏目录 → 票据 →
//! 下载 TFA zip(`export/all?format=tfa`,含 `{lang}/archive*.tfa` + `index.tfi`)
//! → 校验 → 事务式替换 `languages/{lang}/` → 写回 ini 版本。

use std::io::{Read, Write};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::appdata;
use crate::client::{Client, DownloadProgress};
use crate::config::{self, Config};
use crate::diag;
use crate::game;
use crate::game_legacy::normalize_legacy_version;
use crate::gamedir;
use crate::i18n;
use crate::util::{is_permission_error_msg, sha256_file_or_empty};

/// 手动检查最小间隔(防高频检查触发边缘 WAF)
pub const MANUAL_CHECK_COOLDOWN: Duration = Duration::from_secs(30);
/// 自动检查调度粒度;实际周期读配置 `CheckIntervalMs`
pub const AUTO_CHECK_TICK: Duration = Duration::from_secs(60);
/// 语言目录里没有任何 ttf 时自动安装的默认字体
pub const DEFAULT_LANGUAGE_FONT: &str = "HarmonyOS_Sans_SC_Medium.ttf";

/// 更新流程模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// 只检查不下载(手动检查 / 轮询 / 切目标)
    Check,
    /// 下载 + 校验,不写入游戏(调试构建的 E2E 通道)
    DownloadVerify,
    /// 下载 + 校验 + 写入游戏(用户点「下载更新」)
    Install,
}

/// 更新状态(JSON 键名与 1.0.2 前端 `State` 完全一致)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub phase: String,
    /// 稳定键:由消费方在渲染时本地化(前端 `t()` / 托盘各自渲染)
    pub text_key: String,
    /// 稳定键的占位参数
    pub text_args: Option<Vec<String>>,
    /// 无法键化的透传文本(生成时已本地化)
    pub text_raw: String,
    pub progress: f64,
    /// 本次下载已收到的字节数（0 = 没有在下载）
    #[serde(default)]
    pub downloaded_bytes: u64,
    /// 本次下载的总字节数（0 = 服务器没给 Content-Length）
    #[serde(default)]
    pub total_bytes: u64,
    pub current_version: String,
    pub latest_version: String,
    /// 游戏目录来源稳定码(`via.steam-registry` 等,前端映射)
    pub via: String,
    /// 当前目标解析出的游戏目录
    pub game_dir: String,
    /// 当前目标 id(显示名由前端映射)
    pub target: String,
    pub last_check_at: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            phase: "idle".to_string(),
            text_key: "state.idle".to_string(),
            text_args: None,
            text_raw: String::new(),
            progress: 0.0,
            downloaded_bytes: 0,
            total_bytes: 0,
            current_version: "0.0.0".to_string(),
            latest_version: String::new(),
            via: String::new(),
            game_dir: String::new(),
            target: "SteamLive".to_string(),
            last_check_at: String::new(),
        }
    }
}

impl State {
    /// 按当前界面语言渲染状态文本(托盘 tooltip 等直接调用)
    pub fn display_text(&self) -> String {
        if !self.text_key.is_empty() {
            let args: Vec<String> = self.text_args.clone().unwrap_or_default();
            return i18n::tf(&self.text_key, &args);
        }
        self.text_raw.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    /// `uptodate` | `downloaded` | `installed` | `deferred` | `error` | `busy`
    pub kind: String,
    pub detail: String,
}

impl Outcome {
    fn new(kind: &str, detail: impl Into<String>) -> Self {
        Self {
            kind: kind.to_string(),
            detail: detail.into(),
        }
    }
}

/// 安装后字体文件名无法自动确定时的待选择信息
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingFontChoice {
    pub language: String,
    pub lang_dir: String,
    pub declared: String,
    pub candidates: Vec<crate::game_font::FontChoiceFile>,
}

fn pending_font_choice_path() -> Option<PathBuf> {
    appdata::ensure()
        .ok()
        .map(|d| d.join("pending-font-choice.json"))
}

pub fn save_pending_font_choice(c: &PendingFontChoice) -> Result<(), String> {
    let p = pending_font_choice_path().ok_or("应用数据目录不可用")?;
    let data = serde_json::to_vec(c).map_err(|e| e.to_string())?;
    std::fs::write(p, data).map_err(|e| e.to_string())
}

pub fn load_pending_font_choice() -> Option<PendingFontChoice> {
    let p = pending_font_choice_path()?;
    let data = std::fs::read(p).ok()?;
    let c: PendingFontChoice = serde_json::from_slice(&data).ok()?;
    if c.lang_dir.is_empty() || c.declared.is_empty() || c.candidates.is_empty() {
        return None;
    }
    Some(c)
}

pub fn clear_pending_font_choice() -> Result<(), String> {
    if let Some(p) = pending_font_choice_path() {
        match std::fs::remove_file(p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

/// 状态变化回调集合(由命令层注入:发 Tauri 事件 / 弹系统通知)
pub struct Hooks {
    pub on_state: Box<dyn Fn(&State) + Send + Sync>,
    pub on_new_version: Box<dyn Fn(&str) + Send + Sync>,
    pub on_game_confirm: Box<dyn Fn(&str) + Send + Sync>,
}

struct Inner {
    cfg: Config,
    /// Bumped whenever `cfg` changes; protects results computed outside the lock.
    cfg_revision: u64,
    ini_path: PathBuf,
    /// `Arc`:`Client` 内部会话有锁、HTTP 客户端本身是并发安全的,
    /// 网络请求必须在持有 `inner` 锁之外进行(进度回调还要回写 state)。
    client: Arc<Client>,
    state: State,
    busy: bool,
    /// 最近一次检查尝试(成功/失败都算)。自动调度以它为基准,
    /// 避免只用落盘的 `last_check_at`(只记成功)导致失败后每 tick 重试。
    last_attempt: Option<Instant>,
    last_manual_check: Option<Instant>,
    last_notified: String,
    gate: Option<mpsc::Sender<bool>>,
}

pub struct Updater {
    inner: Mutex<Inner>,
    hooks: Arc<Hooks>,
    auto_check_started: AtomicBool,
}

const LOCK_DIAGNOSTIC_THRESHOLD: Duration = Duration::from_millis(100);

struct TimedInnerGuard<'a> {
    guard: Option<std::sync::MutexGuard<'a, Inner>>,
    waited: Duration,
    acquired_at: Instant,
}

impl Deref for TimedInnerGuard<'_> {
    type Target = Inner;

    fn deref(&self) -> &Self::Target {
        self.guard.as_ref().expect("updater lock guard missing")
    }
}

impl DerefMut for TimedInnerGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_mut().expect("updater lock guard missing")
    }
}

impl Drop for TimedInnerGuard<'_> {
    fn drop(&mut self) {
        let held = self.acquired_at.elapsed();
        drop(self.guard.take());
        if self.waited >= LOCK_DIAGNOSTIC_THRESHOLD || held >= LOCK_DIAGNOSTIC_THRESHOLD {
            diag::warn(
                "updater-lock",
                format!(
                    "inner wait_ms={} hold_ms={} threshold_ms={}",
                    self.waited.as_millis(),
                    held.as_millis(),
                    LOCK_DIAGNOSTIC_THRESHOLD.as_millis()
                ),
            );
        }
    }
}

/// 校验游戏目录中对应汉化语言包是否实际存在且非空。
/// 当游戏目录尚未解析或语言为空时返回 `true`，不阻断「已是最新」判定。
fn has_installed_language(game_dir: &str, language: &str) -> bool {
    if game_dir.is_empty() || language.is_empty() {
        return true;
    }
    if !game::installed_language_version(game_dir, language).is_empty() {
        return true;
    }
    let dir = game::language_dir(game_dir, language);
    match std::fs::read_dir(&dir) {
        Ok(entries) => entries.flatten().any(|e| !e.path().is_dir()),
        Err(_) => false,
    }
}

/// 从目标槽位读缓存检查结果(启动 / 切目标零后端调用)
pub fn cached_state(cfg: &Config) -> State {
    let mut st = cached_state_without_dir(cfg);
    // 预解析游戏目录供主页展示(纯本地注册表+文件探测,零网络)
    if let Ok((dir, via)) = resolve_target_dir(cfg) {
        if !dir.is_empty() || !via.is_empty() {
            st.via = via;
            st.game_dir = dir;
        }
    }
    if st.phase == "uptodate" && !has_installed_language(&st.game_dir, &cfg.language) {
        st.phase = "deferred".to_string();
        st.text_key = "state.deferred".to_string();
        st.text_args = Some(vec![st.latest_version.clone()]);
    }
    st
}

fn cached_state_without_dir(cfg: &Config) -> State {
    let tc = cfg.target_cfg_ref(&cfg.active_target);
    let latest = tc.latest_version.clone();
    let mut st = State {
        current_version: cfg.active_current_version(),
        target: cfg.active_target.clone(),
        last_check_at: tc.last_check_at.clone(),
        ..Default::default()
    };
    if latest.is_empty() {
        st.phase = "idle".to_string();
        st.text_key = "state.idle".to_string();
    } else if latest == st.current_version {
        st.phase = "uptodate".to_string();
        st.latest_version = latest;
        st.text_key = "state.uptodate".to_string();
    } else {
        st.phase = "deferred".to_string();
        st.text_key = "state.deferred".to_string();
        st.text_args = Some(vec![latest.clone()]);
        st.latest_version = latest;
    }
    st
}

fn resolve_target_dir(cfg: &Config) -> Result<(String, String), String> {
    gamedir::resolve_target_dir(&cfg.active_target, &cfg.custom_live, &cfg.custom_pts)
}

/// 配置里的自动检查周期;低于 1 分钟按 1 小时处理(防误填打爆服务端)
fn effective_period(ms: i64) -> Duration {
    if ms < 60_000 {
        Duration::from_secs(3600)
    } else {
        Duration::from_millis(ms as u64)
    }
}

/// 解析 `last_check_at`(`YYYY-MM-DD HH:MM:SS`,本地时间)到"距今多久"。
/// 解析失败或时钟回拨(负数)都返回 None,调用方按"没有有效记录"处理。
fn elapsed_since_stamp(stamp: &str) -> Option<Duration> {
    let naive = chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S").ok()?;
    let dt = naive.and_local_timezone(chrono::Local).single()?;
    (chrono::Local::now() - dt).to_std().ok()
}

/// 距最近一次检查尝试的时间:优先进程内尝试记录(含失败),
/// 回退到磁盘上的最后一次成功时间。
fn since_last_check(g: &Inner) -> Option<Duration> {
    g.last_attempt
        .map(|t| t.elapsed())
        .or_else(|| elapsed_since_stamp(&g.cfg.target_cfg_ref(&g.cfg.active_target).last_check_at))
}

/// 周期抖动 ±10%:避免同一时间安装/升级的客户端整齐地打服务端
fn jittered(period: Duration) -> Duration {
    period.mul_f64(0.9 + rand::random::<f64>() * 0.2)
}

/// 没有历史记录(首次)或已等满周期即到期
fn is_due(since: Option<Duration>, wait: Duration) -> bool {
    since.map_or(true, |e| e >= wait)
}

impl Updater {
    pub fn new(mut cfg: Config, ini_path: PathBuf, hooks: Hooks) -> Self {
        // 修复历史版本基线:旧 ISS 可能写入过 "Trove汉化3.5.8" 之类的 DisplayVersion
        for tc in cfg.targets.values_mut() {
            tc.current_version = normalize_legacy_version(&tc.current_version);
        }
        let client = Arc::new(Client::new(&cfg.backend_url));
        let state = cached_state(&cfg);
        Self {
            inner: Mutex::new(Inner {
                cfg,
                cfg_revision: 0,
                ini_path,
                client,
                state,
                busy: false,
                last_attempt: None,
                last_manual_check: None,
                last_notified: String::new(),
                gate: None,
            }),
            hooks: Arc::new(hooks),
            auto_check_started: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> TimedInnerGuard<'_> {
        let started = Instant::now();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let waited = started.elapsed();
        TimedInnerGuard {
            guard: Some(guard),
            waited,
            acquired_at: Instant::now(),
        }
    }

    pub fn state(&self) -> State {
        self.lock().state.clone()
    }

    pub fn config(&self) -> Config {
        self.lock().cfg.clone()
    }

    pub(crate) fn config_snapshot_with_revision(&self) -> (Config, u64) {
        let g = self.lock();
        (g.cfg.clone(), g.cfg_revision)
    }

    /// 当前后端客户端(字体下载 / 更新日志等只读用途)。
    /// 取出 `Arc` 后即可脱离 `inner` 锁做网络请求。
    pub fn client(&self) -> Arc<Client> {
        self.lock().client.clone()
    }

    pub fn apply_config(self: &Arc<Self>, c: Config) -> Result<(), String> {
        let mut c = c;
        c.normalize();
        let (mut state, cfg_snapshot, ini_path, need_first_check, active_changed) = loop {
            let (revision, active_changed, backend_changed, next_cfg) = {
                let g = self.lock();
                let active_changed = c.active_target != g.cfg.active_target;
                if g.busy && active_changed {
                    return Err(i18n::t("err.busyTarget"));
                }
                let mut next_cfg = c.clone();
                // 后端权威字段:每目标版本与模组档案只由更新流程/启禁用写,前端快照不参与
                next_cfg.targets = g.cfg.targets.clone();
                (
                    g.cfg_revision,
                    active_changed,
                    next_cfg.backend_url != g.cfg.backend_url,
                    next_cfg,
                )
            };
            let new_client = backend_changed.then(|| Arc::new(Client::new(&next_cfg.backend_url)));
            let resolved_dir = resolve_target_dir(&next_cfg);
            let active_state = active_changed.then(|| cached_state_without_dir(&next_cfg));
            let mut g = self.lock();
            if g.cfg_revision != revision {
                continue;
            }
            if g.busy && active_changed {
                return Err(i18n::t("err.busyTarget"));
            }
            g.cfg = next_cfg.clone();
            if let Some(client) = new_client {
                g.client = client;
            }
            if active_changed || backend_changed {
                // 换目标/换后端后,旧目标的尝试时间不能压制新目标的补查
                g.last_attempt = None;
            }
            let need_first_check = if active_changed {
                let mut state = active_state.expect("active target state missing");
                if let Ok((dir, via)) = resolved_dir {
                    if !dir.is_empty() || !via.is_empty() {
                        state.via = via;
                        state.game_dir = dir;
                    }
                }
                g.state = state;
                let period = effective_period(g.cfg.check_interval_ms);
                is_due(since_last_check(&g), period)
            } else {
                // 同目标保存设置:自定义路径可能已变,目录重新解析;保留并发更新的状态字段
                g.state.current_version = g.cfg.active_current_version();
                g.state.target = g.cfg.active_target.clone();
                match resolved_dir {
                    Ok((dir, via)) => {
                        g.state.via = via;
                        g.state.game_dir = dir;
                    }
                    Err(_) => {
                        g.state.via = String::new();
                        g.state.game_dir = String::new();
                    }
                }
                // 换后端后版本基线可能完全不同,立即补查一次
                backend_changed
            };
            g.cfg_revision = g.cfg_revision.wrapping_add(1);
            break (
                g.state.clone(),
                g.cfg.clone(),
                g.ini_path.clone(),
                need_first_check,
                active_changed,
            );
        };
        if active_changed {
            // 选中目标变了:把新目标的模组启禁档案推回游戏 Trove.cfg(best-effort)
            let _ = self.apply_target_mods(&cfg_snapshot.active_target);
            state = self.state();
        }
        (self.hooks.on_state)(&state);
        let res = config::save(&ini_path, &cfg_snapshot).map_err(|e| e.to_string());
        if need_first_check {
            self.spawn_run(RunMode::Check);
        }
        res
    }

    pub fn set_current_version(&self, v: &str) -> Result<(), String> {
        let (cfg, ini_path) = {
            let mut g = self.lock();
            g.cfg.set_active_current_version(v);
            g.state.current_version = v.to_string();
            g.cfg_revision = g.cfg_revision.wrapping_add(1);
            (g.cfg.clone(), g.ini_path.clone())
        };
        config::save(&ini_path, &cfg).map_err(|e| e.to_string())
    }

    /// 标记首跑自迁移发起时间。走整份 save_config 会带 shell 的 cfg 快照,
    /// 启动期快照过时(busy 且 active_target 变化)会被 apply_config 拒绝 ——
    /// 与 set_current_version 同构:锁内直改内部 cfg 单字段,再整份落盘。
    pub fn mark_self_migrated(&self, ts: i64) -> Result<(), String> {
        let (cfg, ini_path) = {
            let mut g = self.lock();
            g.cfg.self_migrate_at = ts;
            g.cfg_revision = g.cfg_revision.wrapping_add(1);
            (g.cfg.clone(), g.ini_path.clone())
        };
        config::save(&ini_path, &cfg).map_err(|e| e.to_string())
    }

    /// 首次进入时用已安装语言包补录当前版本。
    ///
    /// `dirs` 为 targetID → 真实游戏目录,由调用方用注册表/自定义配置组装
    /// (不含运行中进程兜底,避免把未安装的目标误判成运行目录)。
    /// 只填充 `CurrentVersion` 为空的槽位(`0.0.0` 也视为空),已有版本一律不覆盖。
    pub fn backfill_current_versions(
        &self,
        dirs: &std::collections::HashMap<String, String>,
    ) -> Result<(), String> {
        let revision = self.lock().cfg_revision;
        self.backfill_current_versions_at_revision(dirs, revision)
    }

    pub(crate) fn backfill_current_versions_at_revision(
        &self,
        dirs: &std::collections::HashMap<String, String>,
        expected_revision: u64,
    ) -> Result<(), String> {
        let (revision, mut next_cfg) = {
            let g = self.lock();
            (g.cfg_revision, g.cfg.clone())
        };
        if revision != expected_revision {
            diag::warn(
                "updater",
                "丢弃补录版本: 目录清单对应的配置已变化",
            );
            return Ok(());
        }
        let language = next_cfg.language.clone();
        let mut discovered = std::collections::HashMap::new();
        for (id, dir) in dirs {
            if dir.is_empty() || !config::is_target_id(id) {
                continue;
            }
            let cur = next_cfg
                .target_cfg_ref(id)
                .current_version
                .trim()
                .to_string();
            if !cur.is_empty() && cur != "0.0.0" {
                continue; // 已有版本:可能是 ISS 安装器记录或上次更新写入
            }
            let version = game::installed_language_version(dir, &language);
            if !version.is_empty() {
                discovered.insert(id.clone(), version);
            }
        }
        if discovered.is_empty() {
            return Ok(());
        }
        for (id, version) in &discovered {
            next_cfg.target_cfg(id).current_version = version.clone();
        }
        // 包含目录探测在内的缓存状态构造都在锁外完成。
        let state = cached_state(&next_cfg);
        let (state, cfg, ini_path) = {
            let mut g = self.lock();
            if g.cfg_revision != revision || g.cfg.language != language {
                drop(g);
                diag::warn(
                    "updater",
                    "丢弃补录版本: 配置在语言包探测期间已变化",
                );
                return Ok(());
            }
            let mut applied = false;
            for (id, version) in &discovered {
                let current = g.cfg.target_cfg_ref(id).current_version.trim().to_string();
                if current.is_empty() || current == "0.0.0" {
                    g.cfg.target_cfg(id).current_version = version.clone();
                    applied = true;
                }
            }
            if !applied {
                drop(g);
                diag::warn(
                    "updater",
                    "丢弃补录版本: 目标版本已被其他操作填写",
                );
                return Ok(());
            }
            // 配置修订号的比较保证下列快照仍对应刚才解析过的目标身份。
            g.cfg_revision = g.cfg_revision.wrapping_add(1);
            g.state = state;
            (g.state.clone(), g.cfg.clone(), g.ini_path.clone())
        };
        (self.hooks.on_state)(&state);
        config::save(&ini_path, &cfg).map_err(|e| e.to_string())
    }

    /// 把检查到的服务端版本写入当前目标槽位并持久化(切目标读缓存)
    fn record_check_result(&self, version: &str) {
        let (cfg, ini_path) = {
            let mut g = self.lock();
            let id = g.cfg.active_target.clone();
            let stamp = config::now_stamp();
            {
                let tc = g.cfg.target_cfg(&id);
                tc.latest_version = version.to_string();
                tc.last_check_at = stamp.clone();
            }
            g.cfg_revision = g.cfg_revision.wrapping_add(1);
            g.state.latest_version = version.to_string();
            g.state.last_check_at = stamp;
            (g.cfg.clone(), g.ini_path.clone())
        };
        let _ = config::save(&ini_path, &cfg);
    }

    /// 手动检查:限频(30s),只查不下载
    pub fn check_now(&self) -> Outcome {
        {
            let g = self.lock();
            if let Some(last) = g.last_manual_check {
                let elapsed = last.elapsed();
                if elapsed < MANUAL_CHECK_COOLDOWN {
                    let remain = (MANUAL_CHECK_COOLDOWN - elapsed).as_secs() + 1;
                    return Outcome::new("busy", i18n::tf("err.freqCheck", &[remain.to_string()]));
                }
            }
        }
        self.lock().last_manual_check = Some(Instant::now());
        self.run_once(RunMode::Check)
    }

    /// 在后台线程跑一次更新(命令层用,立即返回)
    pub fn spawn_run(self: &Arc<Self>, mode: RunMode) {
        if self.lock().busy {
            return;
        }
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let _ = me.run_once(mode);
        });
    }

    /// 按配置的检查间隔自动检查活跃目标(仅检查不下载)。
    ///
    /// 每个 60s tick 都从"最近一次尝试/最后一次成功检查"重新计算是否到期,
    /// 因此手动检查、启动补查、切目标都会重置倒计时;周期本身带 ±10% 抖动。
    pub fn start_auto_check(self: &Arc<Self>) {
        if self.auto_check_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::clone(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(AUTO_CHECK_TICK);
            let (since, wait) = {
                let g = me.lock();
                (
                    since_last_check(&g),
                    jittered(effective_period(g.cfg.check_interval_ms)),
                )
            };
            if is_due(since, wait) {
                let _ = me.run_once(RunMode::Check);
            }
        });
    }

    /// 启动时:从未检查过,或距上次检查已超过一个周期,则补一次检查。
    ///
    /// 补查前做抖动,避免 Windows 登录/开机时所有客户端同时请求:
    /// 首次使用 0~5s(尽快出结果),已有缓存但过期 0~45s。
    pub fn ensure_checked(&self) {
        let (never, stale) = {
            let g = self.lock();
            let tc = g.cfg.target_cfg_ref(&g.cfg.active_target);
            let never = tc.last_check_at.is_empty() && tc.latest_version.is_empty();
            let stale = never
                || is_due(
                    since_last_check(&g),
                    effective_period(g.cfg.check_interval_ms),
                );
            (never, stale)
        };
        if !stale {
            return;
        }

        let max_delay: u64 = if never { 5 } else { 45 };
        let delay = rand::thread_rng().gen_range(0..=max_delay);
        if delay > 0 {
            std::thread::sleep(Duration::from_secs(delay));
        }
        if !self.lock().busy {
            let _ = self.run_once(RunMode::Check);
        }
    }

    /// 把 Trove.cfg 当前的 DisabledMods 快照进目标档案(启禁用操作后调用)
    pub fn sync_target_mods(&self, target_id: &str) -> Result<(), String> {
        self.sync_target_mods_at_revision(target_id, None)
    }

    pub(crate) fn sync_target_mods_at_revision(
        &self,
        target_id: &str,
        expected_revision: Option<u64>,
    ) -> Result<(), String> {
        // 游戏从未生成过 Trove.cfg 时,空 DisabledMods 不能覆盖已保存的档案
        if !game::trove_cfg_exists() {
            return Ok(());
        }
        if !config::is_target_id(target_id) {
            return Ok(());
        }
        let (revision, ini_path) = {
            let g = self.lock();
            (g.cfg_revision, g.ini_path.clone())
        };
        if expected_revision.is_some_and(|expected| expected != revision) {
            diag::warn(
                "updater",
                format!("丢弃 DisabledMods 同步: 目标快照已变化 target={target_id}"),
            );
            return Ok(());
        }
        let serialized = game::serialize_disabled_mods(&game::disabled_mods());
        let cfg = {
            let mut g = self.lock();
            if g.cfg_revision != revision {
                drop(g);
                diag::warn(
                    "updater",
                    format!("丢弃 DisabledMods 同步: 配置已变化 target={target_id}"),
                );
                return Ok(());
            }
            g.cfg.target_cfg(target_id).disabled_mods = serialized;
            g.cfg_revision = g.cfg_revision.wrapping_add(1);
            g.cfg.clone()
        };
        config::save(&ini_path, &cfg).map_err(|e| e.to_string())
    }

    /// 把目标档案应用为 Trove.cfg 的 DisabledMods
    pub fn apply_target_mods(&self, target_id: &str) -> Result<(), String> {
        let cfg = self.config();
        let (game_dir, _) =
            gamedir::resolve_target_dir(target_id, &cfg.custom_live, &cfg.custom_pts)?;
        let _write_lock = crate::target_write_lock::TargetWriteLock::acquire(Path::new(&game_dir))?;
        let val = cfg.target_cfg_ref(target_id).disabled_mods.clone();
        let mut m = std::collections::HashMap::new();
        game::parse_disabled_mods(&val, &mut m);
        game::set_disabled_mods(&m)
    }

    /// 用户在 modal 点「已关闭游戏,继续」
    pub fn confirm_game_closed(&self) {
        if let Some(g) = self.lock().gate.clone() {
            let _ = g.send(true);
        }
    }

    /// 用户取消本次更新
    pub fn cancel_update(&self) {
        if let Some(g) = self.lock().gate.clone() {
            let _ = g.send(false);
        }
    }

    /// 更新状态文本(稳定键 + 占位参数,渲染时本地化)
    fn set_state(&self, phase: &str, key: &str, args: &[String]) {
        let st = {
            let mut g = self.lock();
            g.state.phase = phase.to_string();
            g.state.text_key = key.to_string();
            g.state.text_args = if args.is_empty() {
                None
            } else {
                Some(args.to_vec())
            };
            g.state.text_raw = String::new();
            g.state.last_check_at = config::now_stamp();
            g.state.clone()
        };
        (self.hooks.on_state)(&st);
    }

    /// 更新状态文本(无法键化的透传文本,生成时已本地化)
    fn set_state_raw(&self, phase: &str, raw: &str) {
        let st = {
            let mut g = self.lock();
            g.state.phase = phase.to_string();
            g.state.text_key = String::new();
            g.state.text_args = None;
            g.state.text_raw = raw.to_string();
            g.state.last_check_at = config::now_stamp();
            g.state.clone()
        };
        (self.hooks.on_state)(&st);
    }

    fn set_progress(&self, pr: DownloadProgress) {
        let mut g = self.lock();
        g.state.progress = pr.pct();
        g.state.downloaded_bytes = pr.done;
        g.state.total_bytes = pr.total.unwrap_or(0);
    }

    /// 完整更新流程
    pub fn run_once(&self, mode: RunMode) -> Outcome {
        {
            let mut g = self.lock();
            if g.busy {
                return Outcome::new("busy", i18n::t("err.busyCheck"));
            }
            g.busy = true;
            // 记录"尝试"而非"成功":失败也按一个周期退避,不能每 tick 重试
            g.last_attempt = Some(Instant::now());
        }
        let outcome = self.run_once_inner(mode);
        self.lock().busy = false;
        // 一次更新流程的最终结果：成功/失败都留痕，和上面各阶段的细日志互相印证。
        if outcome.kind == "error" {
            diag::error(
                "update",
                format!(
                    "流程结束 mode={mode:?} kind={} {}",
                    outcome.kind, outcome.detail
                ),
            );
        } else {
            diag::info(
                "update",
                format!(
                    "流程结束 mode={mode:?} kind={} {}",
                    outcome.kind, outcome.detail
                ),
            );
        }
        outcome
    }

    fn run_once_inner(&self, mode: RunMode) -> Outcome {
        let cfg = self.config();
        diag::info(
            "update",
            format!(
                "开始 mode={mode:?} target={} lang={} current={}",
                cfg.active_target,
                cfg.language,
                cfg.active_current_version()
            ),
        );
        self.set_state("checking", "state.checking", &[]);
        write_status("checking");

        // 0. 游戏目录:尽力解析(仅供展示与安装复用;未找到不阻断"已是最新"判定)
        let (game_dir, dir_err) = match resolve_target_dir(&cfg) {
            Ok((dir, via)) => {
                let mut g = self.lock();
                g.state.via = via;
                g.state.game_dir = dir.clone();
                g.state.target = cfg.active_target.clone();
                (dir, None)
            }
            Err(e) => {
                let mut g = self.lock();
                g.state.via = String::new();
                g.state.game_dir = String::new();
                g.state.target = cfg.active_target.clone();
                (String::new(), Some(e))
            }
        };
        if let Some(e) = &dir_err {
            diag::warn(
                "update",
                format!("游戏目录未解析 target={} err={e}", cfg.active_target),
            );
        }

        // 1. 签名查版本
        let cl = self.client();
        let info = match cl.get_info(&cfg.language) {
            Ok(i) => i,
            Err(e) => {
                diag::error(
                    "update",
                    format!(
                        "查询汉化版本失败 target={} lang={} err={e}",
                        cfg.active_target, cfg.language
                    ),
                );
                let d = format!("error: {} ({})", i18n::t("state.connectError"), e);
                write_status(&d);
                self.set_state("error", "state.connectError", &[]);
                return Outcome::new("error", d);
            }
        };
        if info.version.is_empty() {
            diag::error(
                "update",
                format!(
                    "服务端版本为空 target={} lang={} available={} building={}",
                    cfg.active_target, cfg.language, info.available, info.building
                ),
            );
            let d = format!("error: {}", i18n::t("state.serverBad"));
            write_status(&d);
            self.set_state("error", "state.serverBad", &[]);
            return Outcome::new("error", d);
        }
        self.record_check_result(&info.version);

        if info.building {
            let d = format!("server-building: v{}", info.version);
            write_status(&d);
            self.set_state("checking", "state.building", std::slice::from_ref(&info.version));
            return Outcome::new("deferred", d);
        }
        if !info.available {
            let msg = if info.message.is_empty() {
                i18n::t("state.unavailable")
            } else {
                info.message.clone()
            };
            write_status(&format!("unavailable: {msg}"));
            self.set_state_raw("checking", &msg);
            return Outcome::new("deferred", msg);
        }
        if info.version == cfg.active_current_version() {
            if has_installed_language(&game_dir, &cfg.language) {
                let d = format!("up-to-date: v{}", info.version);
                write_status(&d);
                self.set_state("uptodate", "state.uptodateShort", &[]);
                return Outcome::new("uptodate", d);
            }
            diag::warn(
                "update",
                format!(
                    "配置版本已是 v{}，但本地语言目录缺失或为空 target={} lang={} game_dir={}",
                    info.version, cfg.active_target, cfg.language, game_dir
                ),
            );
        }

        // 2. 检测到新汉化 → 系统通知(同版本去重)
        let need_notify = {
            let mut g = self.lock();
            let need = g.last_notified != info.version;
            g.last_notified = info.version.clone();
            need
        };
        if need_notify {
            (self.hooks.on_new_version)(&info.version);
        }

        // 3. 检查模式:只报告新版本,下载由用户点「下载更新」
        if mode == RunMode::Check {
            let d = format!("new-version: v{}", info.version);
            write_status(&d);
            self.set_state("deferred", "state.newVersionFound", std::slice::from_ref(&info.version));
            return Outcome::new("deferred", d);
        }

        // 4. 安装模式:游戏运行中 → 弹窗确认「关闭游戏后才继续」
        if mode == RunMode::Install && gamedir::is_game_running() {
            if let Err(e) = self.wait_for_game_closed(&info.version) {
                diag::warn(
                    "update",
                    format!("等待关闭游戏未完成 version={} reason={e}", info.version),
                );
                let d = format!("deferred: {e}");
                write_status(&d);
                self.set_state_raw("deferred", &e);
                return Outcome::new("deferred", d);
            }
        }

        // 4b. 安装模式必须能定位游戏目录(下载校验不写游戏)
        if mode == RunMode::Install {
            if let Some(e) = &dir_err {
                diag::error(
                    "update",
                    format!(
                        "安装中止: 未定位游戏目录 target={} version={} err={e}",
                        cfg.active_target, info.version
                    ),
                );
                let d = format!("error: {e}");
                write_status(&d);
                self.set_state_raw("error", e);
                return Outcome::new("error", d);
            }
        }

        // 5. 票据 + 下载与 info.Version 对应的版本快照
        let ticket_url = match cl.issue_ticket_export_all(&cfg.language, &info.version) {
            Ok(u) => u,
            Err(e) => {
                diag::error(
                    "update",
                    format!(
                        "申请下载票据失败 target={} version={} lang={} err={e}",
                        cfg.active_target, info.version, cfg.language
                    ),
                );
                let d = format!("error: {} ({})", i18n::t("state.ticketError"), e);
                write_status(&d);
                self.set_state("error", "state.ticketError", &[]);
                return Outcome::new("error", d);
            }
        };

        // 下载目录:相对路径按应用数据目录解析
        let download_dir = if Path::new(&cfg.download_path).is_absolute() {
            PathBuf::from(&cfg.download_path)
        } else {
            match appdata::ensure() {
                Ok(data_dir) => data_dir.join(&cfg.download_path),
                Err(e) => {
                    diag::error(
                        "update",
                        format!(
                            "下载目录不可用 data={} err={e}",
                            appdata::dir().to_string_lossy()
                        ),
                    );
                    let d = format!(
                        "error: {} ({})",
                        i18n::tf(
                            "state.downloadDirError",
                            &[appdata::dir().to_string_lossy().to_string()]
                        ),
                        e
                    );
                    write_status(&d);
                    self.set_state(
                        "error",
                        "state.downloadDirError",
                        &[appdata::dir().to_string_lossy().to_string()],
                    );
                    return Outcome::new("error", d);
                }
            }
        };
        if let Err(e) = std::fs::create_dir_all(&download_dir) {
            let msg = e.to_string();
            diag::error(
                "update",
                format!(
                    "创建下载目录失败 dir={} permission={} err={msg}",
                    download_dir.display(),
                    is_permission_error_msg(&msg)
                ),
            );
            let key = if is_permission_error_msg(&msg) {
                "state.permissionError"
            } else {
                "state.downloadDirError"
            };
            let dir_s = download_dir.to_string_lossy().to_string();
            let d = format!("error: {} ({msg})", i18n::tf(key, std::slice::from_ref(&dir_s)));
            write_status(&d);
            self.set_state("error", key, &[dir_s]);
            return Outcome::new("error", d);
        }
        let zip_path = download_dir.join(format!("translation_{}.zip", info.version));

        self.set_state("downloading", "state.download", std::slice::from_ref(&info.version));
        write_status(&format!("downloading: v{}", info.version));
        self.set_progress(DownloadProgress::default());
        diag::info(
            "update",
            format!(
                "下载汉化 version={} dest={}",
                info.version,
                zip_path.display()
            ),
        );

        let dl = {
            let mut cb = |pr: DownloadProgress| self.set_progress(pr);
            cl.download(&ticket_url, &zip_path, 0, Some(&mut cb))
        };
        if let Err(e) = dl {
            diag::error(
                "update",
                format!(
                    "下载汉化失败 version={} dest={} err={e}",
                    info.version,
                    zip_path.display()
                ),
            );
            let d = format!("error: {} ({e})", i18n::t("state.downloadError"));
            write_status(&d);
            self.set_state("error", "state.downloadError", &[]);
            return Outcome::new("error", d);
        }

        // 6. 校验 zip 内容(index.tfi + ≥1 个 .tfa)
        if let Err(e) = verify_tfa_zip(&zip_path, &cfg.language) {
            diag::error(
                "update",
                format!(
                    "汉化包内容校验失败 version={} zip={} lang={} err={e}",
                    info.version,
                    zip_path.display(),
                    cfg.language
                ),
            );
            let _ = std::fs::remove_file(&zip_path);
            let d = format!("error: {} ({e})", i18n::t("state.verifyError"));
            write_status(&d);
            self.set_state("error", "state.verifyError", &[]);
            return Outcome::new("error", d);
        }
        if mode != RunMode::Install {
            let sha = short(&sha256_file_or_empty(&zip_path));
            let d = format!(
                "downloaded-verified: v{} (zip={}, 目标={})",
                info.version, sha, game_dir
            );
            write_status(&d);
            self.set_state(
                "installing",
                "state.downloadedVerified",
                std::slice::from_ref(&info.version),
            );
            return Outcome::new("downloaded", d);
        }

        // 7. 写入游戏:事务式替换 tfa/tfi
        let _target_write_lock =
            match crate::target_write_lock::TargetWriteLock::acquire(Path::new(&game_dir)) {
                Ok(lock) => lock,
                Err(err) => {
                    write_status(&format!("busy: {err}"));
                    self.set_state_raw("error", &err);
                    return Outcome::new("busy", err);
                }
            };
        self.set_state(
            "installing",
            "state.installingFiles",
            std::slice::from_ref(&info.version),
        );
        write_status(&format!("installing: v{} -> {}", info.version, game_dir));
        if let Err(e) = game::ensure_language_dir(&game_dir, &cfg.language) {
            let msg = e.to_string();
            diag::error(
                "update",
                format!(
                    "创建语言目录失败 game_dir={} lang={} permission={} err={msg}",
                    game_dir,
                    cfg.language,
                    is_permission_error_msg(&msg)
                ),
            );
            if is_permission_error_msg(&msg) {
                let d = format!(
                    "error: {} ({msg})",
                    i18n::tf("state.permissionError", std::slice::from_ref(&game_dir))
                );
                write_status(&d);
                self.set_state("error", "state.permissionError", std::slice::from_ref(&game_dir));
                return Outcome::new("error", d);
            }
            let d = format!("error: {} ({msg})", i18n::t("state.mkdirError"));
            write_status(&d);
            self.set_state("error", "state.mkdirError", &[]);
            return Outcome::new("error", d);
        }
        let lang_dir = game::language_dir(&game_dir, &cfg.language);
        let n = match install_tfa_zip(&zip_path, &lang_dir, &cfg.language) {
            Ok(n) => n,
            Err(e) => {
                let dir_s = lang_dir.to_string_lossy().to_string();
                diag::error(
                    "update",
                    format!(
                        "写入汉化文件失败 version={} zip={} lang_dir={} permission={} err={e}",
                        info.version,
                        zip_path.display(),
                        dir_s,
                        is_permission_error_msg(&e)
                    ),
                );
                if is_permission_error_msg(&e) {
                    let d = format!(
                        "error: {} ({e})",
                        i18n::tf("state.permissionError", std::slice::from_ref(&dir_s))
                    );
                    write_status(&d);
                    self.set_state("error", "state.permissionError", &[dir_s]);
                    return Outcome::new("error", d);
                }
                let d = format!("error: {} ({e})", i18n::t("state.extractError"));
                write_status(&d);
                self.set_state("error", "state.extractError", &[]);
                return Outcome::new("error", d);
            }
        };
        match crate::game_font::ensure_game_font_file_name(&lang_dir) {
            Ok(renamed) if !renamed.is_empty() => {
                write_status(&format!("font renamed: {renamed} -> font"))
            }
            Ok(_) => {}
            Err(e) => diag::warn(
                "update",
                format!("字体文件改名失败 lang_dir={} err={e}", lang_dir.display()),
            ),
        }
        // 语言目录里完全没有 ttf:自动下载并启用默认字体 HarmonyOS Sans SC Medium
        match self.ensure_default_language_font(&cfg, &game_dir, &lang_dir) {
            Err(e) => {
                diag::warn(
                    "update",
                    format!(
                        "自动安装默认字体失败 game_dir={} lang_dir={} err={e}",
                        game_dir,
                        lang_dir.display()
                    ),
                );
                write_status(&format!("default-font-warning: {e}"));
            }
            Ok(label) if !label.is_empty() => {
                write_status(&format!("default-font-installed: {label}"))
            }
            Ok(_) => {}
        }
        // 多个 ttf 且都与 font.binfab 不对应:不猜测,记录待用户选择
        match crate::game_font::detect_game_font_choice(&lang_dir) {
            Some(choice) => {
                if let Err(e) = save_pending_font_choice(&PendingFontChoice {
                    language: cfg.language.clone(),
                    lang_dir: lang_dir.to_string_lossy().to_string(),
                    declared: choice.declared,
                    candidates: choice.candidates,
                }) {
                    diag::warn("update", format!("保存待选字体清单失败: {e}"));
                }
            }
            None => {
                if let Err(e) = clear_pending_font_choice() {
                    diag::debug("update", format!("清理待选字体清单失败: {e}"));
                }
            }
        }
        // 汉化装好后,游戏显示语言不是 zh-Hans 时自动切换
        match ensure_zh_hans_language() {
            Err(e) => {
                diag::warn("update", format!("切换游戏语言为 zh-Hans 失败: {e}"));
                write_status(&format!("language-switch-warning: {e}"));
            }
            Ok(true) => write_status("language-switched: zh-Hans"),
            Ok(false) => {}
        }
        let _ = std::fs::remove_file(&zip_path);

        // 8. 写回版本(失败也不回滚已写入的语言文件,但明确提示用户)
        if let Err(e) = self.set_current_version(&info.version) {
            diag::warn(
                "update",
                format!(
                    "汉化已写入但版本号写回失败 version={} target={} err={e}",
                    info.version, cfg.active_target
                ),
            );
            let d = format!("warning: 语言文件已写入,但版本号写回失败: {e}");
            write_status(&d);
            self.set_state(
                "updated",
                "state.updatedVersionWarn",
                &[info.version.clone(), n.to_string()],
            );
            return Outcome::new("installed", d);
        }
        let d = format!("updated: v{} -> {} ({} 个文件)", info.version, game_dir, n);
        write_status(&d);
        self.set_state(
            "updated",
            "state.updated",
            &[info.version.clone(), n.to_string()],
        );
        Outcome::new("installed", d)
    }

    /// 弹确认窗并等待用户关闭游戏;返回 error = 不继续(取消/超时/仍在跑)
    fn wait_for_game_closed(&self, version: &str) -> Result<(), String> {
        for _ in 0..6 {
            let rx = {
                let mut g = self.lock();
                let (tx, rx) = mpsc::channel::<bool>();
                g.gate = Some(tx);
                rx
            };
            self.set_state("deferred", "state.waitGameClose", &[version.to_string()]);
            write_status(&format!("waiting-game-close: v{version}"));
            (self.hooks.on_game_confirm)(version);

            match rx.recv_timeout(Duration::from_secs(300)) {
                Ok(cont) => {
                    self.lock().gate = None;
                    if !cont {
                        return Err(i18n::t("err.cancelled"));
                    }
                    if !gamedir::is_game_running() {
                        return Ok(()); // 已关闭,继续
                    }
                    // 仍在运行 → 再弹(上限 6 轮)
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.lock().gate = None;
                    return Err(i18n::t("err.gameCloseTimeout"));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.lock().gate = None;
                    return Err(i18n::t("err.cancelled"));
                }
            }
        }
        Err(i18n::t("err.gameNotClosing"))
    }

    /// 语言目录里没有任何 ttf 时自动下载并启用默认字体
    fn ensure_default_language_font(
        &self,
        cfg: &Config,
        game_dir: &str,
        lang_dir: &Path,
    ) -> Result<String, String> {
        if crate::game_font::has_language_ttf(lang_dir) {
            return Ok(String::new());
        }
        let bf = crate::game_font::built_in_fonts()
            .into_iter()
            .find(|b| b.file == DEFAULT_LANGUAGE_FONT);
        let bf = match bf {
            Some(b) => b,
            None => return Err("内置默认字体不存在".to_string()),
        };
        let data_dir = appdata::ensure().map_err(|e| {
            diag::error("font", format!("数据目录不可用 err={e}"));
            e.to_string()
        })?;
        let font_dir = crate::game_font::font_dir(&data_dir);
        std::fs::create_dir_all(&font_dir).map_err(|e| {
            diag::error(
                "font",
                format!("创建字体目录失败 dir={} err={e}", font_dir.display()),
            );
            e.to_string()
        })?;
        let dest = font_dir.join(&bf.file);
        if !dest.is_file() {
            let tmp = font_dir.join(format!("{}.part", bf.file));
            let dl = self.client().download(&bf.url, &tmp, 0, None);
            match dl {
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
                Ok(sha) => {
                    if !sha.eq_ignore_ascii_case(&bf.sha256) {
                        let _ = std::fs::remove_file(&tmp);
                        diag::error(
                            "font",
                            format!(
                                "默认字体校验失败 file={} got={sha} want={}",
                                bf.file, bf.sha256
                            ),
                        );
                        return Err("默认字体校验失败".to_string());
                    }
                    std::fs::rename(&tmp, &dest).map_err(|e| {
                        diag::error(
                            "font",
                            format!(
                                "默认字体落位失败 src={} dst={} err={e}",
                                tmp.display(),
                                dest.display()
                            ),
                        );
                        e.to_string()
                    })?;
                }
            }
        }
        let game_font = crate::game_font::resolve_game_font_file(game_dir, &cfg.language);
        crate::game_font::activate_font(&font_dir, &game_font, &bf.file)?;
        Ok(bf.label)
    }
}

/// 安装完成后确保游戏显示语言为 zh-Hans;返回是否真的做了切换
fn ensure_zh_hans_language() -> Result<bool, String> {
    let cur = game::active_language()?;
    if cur.trim().eq_ignore_ascii_case("zh-Hans") {
        return Ok(false);
    }
    game::set_language("zh-Hans")?;
    Ok(true)
}

// ===================== TFA zip 处理 =====================

/// 校验 zip 内含 `{lang}/index.tfi` 与至少一个 `{lang}/archive*.tfa`
fn verify_tfa_zip(zip_path: &Path, lang: &str) -> Result<(), String> {
    let f = std::fs::File::open(zip_path).map_err(|e| format!("不是有效的 zip: {e}"))?;
    let mut zr = zip::ZipArchive::new(f).map_err(|e| format!("不是有效的 zip: {e}"))?;
    let prefix = format!("{lang}/");
    let mut has_tfi = false;
    let mut tfa_count = 0;
    for i in 0..zr.len() {
        let name = match zr.by_index_raw(i) {
            Ok(f) => f.name().to_string(),
            Err(_) => continue,
        };
        let rel = match name.strip_prefix(&prefix) {
            Some(r) => r.to_string(),
            None => continue,
        };
        if rel.is_empty() || rel.ends_with('/') {
            continue;
        }
        if rel.eq_ignore_ascii_case("index.tfi") {
            has_tfi = true;
        }
        if Path::new(&rel)
            .extension()
            .map(|e| e.to_string_lossy().eq_ignore_ascii_case("tfa"))
            .unwrap_or(false)
        {
            tfa_count += 1;
        }
    }
    if !has_tfi || tfa_count == 0 {
        return Err("缺少 index.tfi 或 .tfa 文件".to_string());
    }
    Ok(())
}

/// 事务式安装语言包:先解压到语言目录同级的临时目录,再备份将被替换/淘汰的旧文件,
/// 最后移入新文件。任一步失败都会回滚,避免把游戏留在「旧分片已删、新分片只解压了
/// 一半」的半套状态。
pub fn install_tfa_zip(zip_path: &Path, lang_dir: &Path, lang: &str) -> Result<usize, String> {
    let parent = lang_dir.parent().ok_or("语言目录无父目录")?;
    let staging = parent.join(format!(".trovepal-install-{}", crate::util::nonce32()));
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let cleanup = |s: &Path| {
        let _ = std::fs::remove_dir_all(s);
    };

    let n = match extract_tfa_zip_to(zip_path, &staging, lang) {
        Ok(n) => n,
        Err(e) => {
            cleanup(&staging);
            return Err(e);
        }
    };
    if n == 0 {
        cleanup(&staging);
        return Err("语言包内没有可安装文件".to_string());
    }

    let backup_dir = staging.join(".backup");
    if let Err(e) = std::fs::create_dir_all(&backup_dir) {
        cleanup(&staging);
        return Err(e.to_string());
    }
    let backed_up = match backup_replaced_files(lang_dir, &backup_dir, &staging) {
        Ok(v) => v,
        Err(e) => {
            cleanup(&staging);
            return Err(e);
        }
    };

    let restore = |newly_installed: &[String]| {
        // 先清掉已移入的新文件,再把备份的旧文件挪回原位
        for name in newly_installed {
            let _ = std::fs::remove_file(lang_dir.join(name));
        }
        for name in &backed_up {
            let _ = std::fs::rename(backup_dir.join(name), lang_dir.join(name));
        }
    };

    let entries = match std::fs::read_dir(&staging) {
        Ok(e) => e,
        Err(e) => {
            restore(&[]);
            cleanup(&staging);
            return Err(e.to_string());
        }
    };
    let mut installed: Vec<String> = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if let Err(e) = std::fs::rename(&p, lang_dir.join(&name)) {
            restore(&installed);
            cleanup(&staging);
            return Err(e.to_string());
        }
        installed.push(name);
    }
    let count = installed.len();
    cleanup(&staging);
    Ok(count)
}

/// 把 `lang_dir` 中「将被新文件覆盖」或「旧版本 tfa/tfi 残留」的文件重命名到
/// `backup_dir`,返回已备份文件名;失败时先把已备份的挪回原位。
fn backup_replaced_files(
    lang_dir: &Path,
    backup_dir: &Path,
    staging: &Path,
) -> Result<Vec<String>, String> {
    let mut new_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for ent in std::fs::read_dir(staging)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        if !ent.path().is_dir() {
            new_names.insert(ent.file_name().to_string_lossy().to_string());
        }
    }
    let mut backed_up: Vec<String> = Vec::new();
    for ent in std::fs::read_dir(lang_dir)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let p = ent.path();
        if p.is_dir() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if !is_tfa_or_tfi(&name) && !new_names.contains(&name) {
            continue; // Font.ttf 等与本次更新无关的文件保持不动
        }
        if let Err(e) = std::fs::rename(&p, backup_dir.join(&name)) {
            for b in backed_up.iter().rev() {
                let _ = std::fs::rename(backup_dir.join(b), lang_dir.join(b));
            }
            return Err(e.to_string());
        }
        backed_up.push(name);
    }
    Ok(backed_up)
}

/// 旧版语言包数据文件(分片数会变,必须整体替换)
fn is_tfa_or_tfi(name: &str) -> bool {
    name.eq_ignore_ascii_case("index.tfi")
        || Path::new(name)
            .extension()
            .map(|e| e.to_string_lossy().eq_ignore_ascii_case("tfa"))
            .unwrap_or(false)
}

/// 解压 zip 中 `{lang}/` 前缀下的文件到 `dest_dir`(平铺,不含前缀)
fn extract_tfa_zip_to(zip_path: &Path, dest_dir: &Path, lang: &str) -> Result<usize, String> {
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut zr = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let prefix = format!("{lang}/");
    let mut n = 0usize;
    for i in 0..zr.len() {
        let mut entry = match zr.by_index(i) {
            Ok(e) => e,
            Err(e) => return Err(e.to_string()),
        };
        let full = entry.name().to_string();
        let rel = match full.strip_prefix(&prefix) {
            Some(r) => r.to_string(),
            None => continue,
        };
        if rel.is_empty() || rel.ends_with('/') || rel.contains("..") {
            continue;
        }
        let base = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        let mut out = std::fs::File::create(dest_dir.join(&base)).map_err(|e| e.to_string())?;
        out.write_all(&buf).map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}

// ===================== 辅助 =====================

/// 把最近一次更新结果写入应用数据目录 `status.txt`(排障用);写失败不影响主流程
pub fn write_status(text: &str) {
    if let Ok(dir) = appdata::ensure() {
        let _ = std::fs::write(dir.join("status.txt"), text);
    }
}

fn short(s: &str) -> String {
    if s.len() > 16 {
        format!("{}...", &s[..16])
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;

    #[test]
    fn period_floor_is_one_hour() {
        assert_eq!(effective_period(0), Duration::from_secs(3600));
        assert_eq!(effective_period(59_999), Duration::from_secs(3600));
        assert_eq!(effective_period(60_000), Duration::from_secs(60));
        assert_eq!(effective_period(1_800_000), Duration::from_secs(1800));
    }

    #[test]
    fn parses_only_valid_stamps() {
        assert!(elapsed_since_stamp("").is_none());
        assert!(elapsed_since_stamp("not a stamp").is_none());
        assert!(elapsed_since_stamp(&config::now_stamp()).is_some());
        assert!(elapsed_since_stamp("2000-01-01 00:00:00").is_some());
        // 时钟回拨/未来时间按"没有有效记录"处理
        assert!(elapsed_since_stamp("2999-01-01 00:00:00").is_none());
    }

    #[test]
    fn jitter_stays_within_ten_percent() {
        let base = Duration::from_secs(3600);
        for _ in 0..200 {
            let d = jittered(base).as_secs();
            assert!((3240..=3960).contains(&d), "jittered={d}");
        }
    }

    #[test]
    fn due_without_history_or_after_wait() {
        let hour = Duration::from_secs(3600);
        assert!(is_due(None, hour));
        assert!(!is_due(Some(Duration::from_secs(3599)), hour));
        assert!(is_due(Some(hour), hour));
        assert!(is_due(Some(Duration::from_secs(7200)), hour));
    }

    #[test]
    fn installed_language_presence_check() {
        let root = std::env::temp_dir().join(format!("trovepal-lang-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let lang_dir = root.join("languages").join("zh-Hans");
        std::fs::create_dir_all(&root.join("languages").join("zh")).unwrap();
        let root_str = root.to_string_lossy();

        // 游戏目录未解析时不阻断判定
        assert!(has_installed_language("", "zh-Hans"));
        // 仅有游戏自带 zh，缺失 zh-Hans
        assert!(!has_installed_language(&root_str, "zh-Hans"));
        // 空的 zh-Hans 目录也不算已安装
        std::fs::create_dir_all(&lang_dir).unwrap();
        assert!(!has_installed_language(&root_str, "zh-Hans"));
        // 含文件后视为存在
        std::fs::write(lang_dir.join("dummy.tfa"), b"ok").unwrap();
        assert!(has_installed_language(&root_str, "zh-Hans"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
