//! 白名单冲突内核驱动的可逆停用 / 恢复（备份注册表后设为禁用并尝试热停）。
//!
//! 安全护栏：
//! - 严格硬编码白名单（仅允许操作 `CONFLICT_DRIVERS` 中的驱动，前后端均校验）。
//! - 修改 `HKLM\SYSTEM\CurrentControlSet\Services\<name>\Start` 前，先导出 `.reg` 备份并持久化
//!   原始启动类型到 `<backup_dir>\driver-start-backup.json`；同一驱动已有备份时绝不覆盖原始值。
//! - 提权 helper 显式接收 `<backup_dir>`，避免在不同管理员账号 UAC 提权时写错用户目录。

use super::{CONFLICT_DRIVERS, ConflictDriverSpec};
use std::path::{Path, PathBuf};

#[cfg(windows)]
use super::{CREATE_NO_WINDOW, decode_cmd_output};
#[cfg(windows)]
use std::os::windows::process::CommandExt;

const BACKUP_FILE: &str = "driver-start-backup.json";

/// 按名称（大小写不敏感）匹配白名单冲突驱动。
pub fn canonical_conflict_driver(name: &str) -> Option<&'static ConflictDriverSpec> {
    let trimmed = name.trim();
    CONFLICT_DRIVERS
        .iter()
        .find(|spec| spec.name.eq_ignore_ascii_case(trimmed))
}

/// 服务/驱动启动类型的可读标签。
pub fn start_type_label(start: u32) -> String {
    crate::i18n::t(match start {
        0 => "launch.diag.driver.start.0",
        1 => "launch.diag.driver.start.1",
        2 => "launch.diag.driver.start.2",
        3 => "launch.diag.driver.start.3",
        4 => "launch.diag.driver.start.4",
        _ => "launch.diag.driver.start.unknown",
    })
}

/// 驱动备份目录（`%LOCALAPPDATA%\TrovePalTools\driver-backups`）。
pub fn backup_dir() -> PathBuf {
    crate::appdata::dir().join("driver-backups")
}

/// 单条驱动原始启动类型备份记录。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DriverBackupEntry {
    pub name: String,
    pub label: String,
    pub side_effect: String,
    pub original_start: u32,
    pub disabled_at: String,
    #[serde(default)]
    pub reg_backup: Option<String>,
}

/// 备份清单（原子写入 `<backup_dir>\driver-start-backup.json`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DriverBackupStore {
    #[serde(default)]
    pub entries: Vec<DriverBackupEntry>,
}

/// 只读列出当前已备份（曾被 TrovePal 停用）的冲突驱动。
pub fn list_backed_up_drivers() -> Vec<DriverBackupEntry> {
    load_backup_store(&backup_dir()).entries
}

pub fn load_backup_store(dir: &Path) -> DriverBackupStore {
    let path = dir.join(BACKUP_FILE);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<DriverBackupStore>(&s).ok())
        .unwrap_or_default()
}

pub fn save_backup_store(dir: &Path, store: &DriverBackupStore) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| crate::i18n::tf("launch.diag.driver.errCreateBackupDir", &[e.to_string()]))?;
    let json = serde_json::to_string_pretty(store)
        .map_err(|e| crate::i18n::tf("launch.diag.driver.errSerializeBackup", &[e.to_string()]))?;
    let dst = dir.join(BACKUP_FILE);
    let tmp = dir.join(format!("{BACKUP_FILE}.tmp"));
    std::fs::write(&tmp, json.as_bytes())
        .map_err(|e| crate::i18n::tf("launch.diag.driver.errWriteBackup", &[e.to_string()]))?;
    std::fs::rename(&tmp, &dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        crate::i18n::tf("launch.diag.driver.errSaveBackup", &[e.to_string()])
    })
}

/// 记录原始启动类型备份；同一驱动若已有备份则保留首次记录的 `original_start`，绝不覆盖。
pub fn record_backup_entry(store: &mut DriverBackupStore, entry: DriverBackupEntry) {
    if store
        .entries
        .iter()
        .any(|e| e.name.eq_ignore_ascii_case(&entry.name))
    {
        return;
    }
    store.entries.push(entry);
}

pub fn remove_backup_entry(store: &mut DriverBackupStore, name: &str) -> Option<DriverBackupEntry> {
    let pos = store
        .entries
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(name))?;
    Some(store.entries.remove(pos))
}

/// 单个驱动操作结果。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DriverOpItem {
    pub name: String,
    pub ok: bool,
    pub stopped: bool,
    pub needs_reboot: bool,
    pub message: String,
}

/// 批量驱动停用 / 恢复结果。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DriverOpResult {
    pub action: String,
    pub ok: bool,
    pub needs_reboot: bool,
    pub error: Option<String>,
    pub items: Vec<DriverOpItem>,
}

/// 提权 helper 动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverHelperAction {
    Disable,
    Restore,
}

/// 提权 helper 参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverHelperArgs {
    pub action: DriverHelperAction,
    pub backup_dir: PathBuf,
    pub out_path: PathBuf,
    pub names: Vec<String>,
    pub lang: String,
}

/// 从当前命令行解析 `--driver-helper <disable|restore> <backup_dir> <out_json_path> <csv_names_or_star> [lang]`。
pub fn parse_driver_helper_args() -> Option<DriverHelperArgs> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    parse_driver_helper_args_from(&args)
}

/// 纯函数：解析并严格校验白名单驱动 helper 参数。
pub fn parse_driver_helper_args_from(args: &[String]) -> Option<DriverHelperArgs> {
    if (args.len() != 5 && args.len() != 6) || args[0] != "--driver-helper" {
        return None;
    }
    let action = match args[1].as_str() {
        "disable" => DriverHelperAction::Disable,
        "restore" => DriverHelperAction::Restore,
        _ => return None,
    };
    let backup_dir = PathBuf::from(&args[2]);
    let out_path = PathBuf::from(&args[3]);
    let raw_names = args[4].trim();
    if raw_names.is_empty() {
        return None;
    }
    let lang = args
        .get(5)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| crate::i18n::BASE_LANG.to_string());

    let names = match (action, raw_names) {
        (DriverHelperAction::Disable, "*") => return None,
        (DriverHelperAction::Restore, "*") => Vec::new(),
        (_, csv) => canonicalize_whitelist(
            &csv.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>(),
        )
        .ok()?,
    };

    if action == DriverHelperAction::Disable && names.is_empty() {
        return None;
    }

    Some(DriverHelperArgs {
        action,
        backup_dir,
        out_path,
        names,
        lang,
    })
}

/// 提权 helper 入口：执行白名单驱动停用/恢复并写入 JSON 后直接退出。
pub fn run_driver_helper(args: &DriverHelperArgs) -> ! {
    crate::i18n::set_language(&args.lang);
    let res = match args.action {
        DriverHelperAction::Disable => disable_conflict_drivers_local(&args.names, &args.backup_dir),
        DriverHelperAction::Restore => restore_conflict_drivers_local(&args.names, &args.backup_dir),
    };
    let ok = match serde_json::to_string(&res) {
        Ok(json) => {
            if let Some(parent) = args.out_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&args.out_path, json).is_ok()
        }
        Err(_) => false,
    };
    std::process::exit(if ok { 0 } else { 1 });
}

fn canonicalize_whitelist(names: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for raw in names {
        let Some(spec) = canonical_conflict_driver(raw) else {
            return Err(crate::i18n::tf(
                "launch.diag.driver.errNotWhitelisted",
                std::slice::from_ref(raw),
            ));
        };
        if !out.iter().any(|n| n.eq_ignore_ascii_case(spec.name)) {
            out.push(spec.name.to_string());
        }
    }
    Ok(out)
}

/// 停用（备份后设为禁用并尝试 `sc stop`）白名单冲突驱动；未提权时通过 UAC helper 执行。
pub fn disable_conflict_drivers(names: &[String]) -> DriverOpResult {
    let canonical = match canonicalize_whitelist(names) {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => {
            return DriverOpResult {
                action: "disable".into(),
                ok: false,
                needs_reboot: false,
                error: Some(crate::i18n::t("launch.diag.driver.errNoneSpecified")),
                items: Vec::new(),
            };
        }
        Err(e) => {
            return DriverOpResult {
                action: "disable".into(),
                ok: false,
                needs_reboot: false,
                error: Some(e),
                items: Vec::new(),
            };
        }
    };
    let dir = backup_dir();
    #[cfg(debug_assertions)]
    if sim_drivers_enabled() {
        return sim_disable_drivers(&canonical, &dir);
    }
    if crate::native::is_elevated() {
        return disable_conflict_drivers_local(&canonical, &dir);
    }
    run_driver_helper_elevated(DriverHelperAction::Disable, &dir, &canonical)
}

/// 恢复已备份的冲突驱动原始启动类型；`names` 为空时恢复全部已备份项。
pub fn restore_conflict_drivers(names: &[String]) -> DriverOpResult {
    let canonical = if names.is_empty() {
        Vec::new()
    } else {
        match canonicalize_whitelist(names) {
            Ok(list) => list,
            Err(e) => {
                return DriverOpResult {
                    action: "restore".into(),
                    ok: false,
                    needs_reboot: false,
                    error: Some(e),
                    items: Vec::new(),
                };
            }
        }
    };
    let dir = backup_dir();
    #[cfg(debug_assertions)]
    if sim_drivers_enabled() {
        return sim_restore_drivers(&canonical, &dir);
    }
    if crate::native::is_elevated() {
        return restore_conflict_drivers_local(&canonical, &dir);
    }
    run_driver_helper_elevated(DriverHelperAction::Restore, &dir, &canonical)
}

#[cfg(windows)]
fn run_driver_helper_elevated(
    action: DriverHelperAction,
    dir: &Path,
    names: &[String],
) -> DriverOpResult {
    let action_str = match action {
        DriverHelperAction::Disable => "disable",
        DriverHelperAction::Restore => "restore",
    };
    let Ok(exe) = std::env::current_exe() else {
        return DriverOpResult {
            action: action_str.into(),
            ok: false,
            needs_reboot: false,
            error: Some(crate::i18n::t("launch.diag.driver.errLocateExe")),
            items: Vec::new(),
        };
    };

    let out_path = std::env::temp_dir().join(format!(
        "trovepal-driver-result-{}-{}.json",
        std::process::id(),
        chrono::Local::now().timestamp_millis()
    ));
    let _ = std::fs::remove_file(&out_path);
    let list_arg = if names.is_empty() {
        "*".to_string()
    } else {
        names.join(",")
    };
    let lang = crate::i18n::current();
    let params = format!(
        "--driver-helper {action_str} \"{}\" \"{}\" \"{list_arg}\" \"{lang}\"",
        dir.display(),
        out_path.display()
    );

    match crate::native::runas_wait(&exe, &params) {
        Ok(_) => {
            let result = std::fs::read_to_string(&out_path)
                .ok()
                .and_then(|s| serde_json::from_str::<DriverOpResult>(&s).ok())
                .unwrap_or_else(|| DriverOpResult {
                    action: action_str.into(),
                    ok: false,
                    needs_reboot: false,
                    error: Some(crate::i18n::t("launch.diag.driver.errHelperInvalid")),
                    items: Vec::new(),
                });
            let _ = std::fs::remove_file(&out_path);
            result
        }
        Err(crate::native::RunAsError::Cancelled) => {
            let _ = std::fs::remove_file(&out_path);
            DriverOpResult {
                action: action_str.into(),
                ok: false,
                needs_reboot: false,
                error: Some(crate::i18n::t("launch.diag.driver.errCancelled")),
                items: Vec::new(),
            }
        }
        Err(crate::native::RunAsError::Failed(msg)) => {
            let _ = std::fs::remove_file(&out_path);
            DriverOpResult {
                action: action_str.into(),
                ok: false,
                needs_reboot: false,
                error: Some(crate::i18n::tf(
                    "launch.diag.driver.errLaunchHelper",
                    &[msg],
                )),
                items: Vec::new(),
            }
        }
    }
}

#[cfg(not(windows))]
fn run_driver_helper_elevated(
    action: DriverHelperAction,
    _dir: &Path,
    _names: &[String],
) -> DriverOpResult {
    DriverOpResult {
        action: match action {
            DriverHelperAction::Disable => "disable",
            DriverHelperAction::Restore => "restore",
        }
        .into(),
        ok: false,
        needs_reboot: false,
        error: Some(crate::i18n::t("launch.diag.driver.errWindowsOnly")),
        items: Vec::new(),
    }
}

#[cfg(windows)]
pub fn disable_conflict_drivers_local(names: &[String], dir: &Path) -> DriverOpResult {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE};
    use winreg::RegKey;

    if !crate::native::is_elevated() {
        return DriverOpResult {
            action: "disable".into(),
            ok: false,
            needs_reboot: false,
            error: Some(crate::i18n::t("launch.diag.driver.errNeedAdminDisable")),
            items: Vec::new(),
        };
    }

    let canonical = match canonicalize_whitelist(names) {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => {
            return DriverOpResult {
                action: "disable".into(),
                ok: false,
                needs_reboot: false,
                error: Some(crate::i18n::t("launch.diag.driver.errNoneSpecified")),
                items: Vec::new(),
            };
        }
        Err(e) => {
            return DriverOpResult {
                action: "disable".into(),
                ok: false,
                needs_reboot: false,
                error: Some(e),
                items: Vec::new(),
            };
        }
    };

    if let Err(e) = std::fs::create_dir_all(dir) {
        return DriverOpResult {
            action: "disable".into(),
            ok: false,
            needs_reboot: false,
            error: Some(crate::i18n::tf(
                "launch.diag.driver.errCreateBackupDir",
                &[e.to_string()],
            )),
            items: Vec::new(),
        };
    }

    let mut store = load_backup_store(dir);
    let mut items = Vec::new();
    let mut any_needs_reboot = false;
    let mut all_ok = true;

    for name in &canonical {
        let Some(spec) = canonical_conflict_driver(name) else {
            continue;
        };
        let subkey = format!(r"SYSTEM\CurrentControlSet\Services\{}", spec.name);
        let key = match RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(&subkey, KEY_QUERY_VALUE | KEY_SET_VALUE)
        {
            Ok(k) => k,
            Err(e) => {
                all_ok = false;
                items.push(DriverOpItem {
                    name: spec.name.to_string(),
                    ok: false,
                    stopped: false,
                    needs_reboot: false,
                    message: crate::i18n::tf("launch.diag.driver.errOpenReg", &[e.to_string()]),
                });
                continue;
            }
        };

        let current_start: u32 = match key.get_value("Start") {
            Ok(v) => v,
            Err(e) => {
                all_ok = false;
                items.push(DriverOpItem {
                    name: spec.name.to_string(),
                    ok: false,
                    stopped: false,
                    needs_reboot: false,
                    message: crate::i18n::tf("launch.diag.driver.errReadStart", &[e.to_string()]),
                });
                continue;
            }
        };

        let already_backed_up = store
            .entries
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(spec.name));
        if !already_backed_up && current_start != 4 {
            let reg_file = dir.join(format!("{}.reg", spec.name));
            let reg_key_full = format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{}", spec.name);
            let reg_backup = std::process::Command::new("reg")
                .args(["export", &reg_key_full, &reg_file.to_string_lossy(), "/y"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|_| reg_file.to_string_lossy().to_string());

            record_backup_entry(
                &mut store,
                DriverBackupEntry {
                    name: spec.name.to_string(),
                    label: spec.label(),
                    side_effect: spec.side_effect(),
                    original_start: current_start,
                    disabled_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    reg_backup,
                },
            );
            // 严格在修改注册表 Start 之前先持久化备份清单
            if let Err(e) = save_backup_store(dir, &store) {
                all_ok = false;
                items.push(DriverOpItem {
                    name: spec.name.to_string(),
                    ok: false,
                    stopped: false,
                    needs_reboot: false,
                    message: crate::i18n::tf("launch.diag.driver.errBackupAbort", &[e]),
                });
                continue;
            }
        }

        if let Err(e) = key.set_value("Start", &4u32) {
            all_ok = false;
            items.push(DriverOpItem {
                name: spec.name.to_string(),
                ok: false,
                stopped: false,
                needs_reboot: false,
                message: crate::i18n::tf(
                    "launch.diag.driver.errWriteDisabled",
                    &[e.to_string()],
                ),
            });
            continue;
        }
        let readback: Option<u32> = key.get_value("Start").ok();
        if readback != Some(4) {
            all_ok = false;
            items.push(DriverOpItem {
                name: spec.name.to_string(),
                ok: false,
                stopped: false,
                needs_reboot: false,
                message: crate::i18n::t("launch.diag.driver.errVerifyDisabled"),
            });
            continue;
        }

        let _ = std::process::Command::new("sc")
            .args(["stop", spec.name])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        let mut stopped = false;
        for _ in 0..10 {
            if is_service_stopped(spec.name) {
                stopped = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }

        let needs_reboot = !stopped;
        any_needs_reboot |= needs_reboot;
        items.push(DriverOpItem {
            name: spec.name.to_string(),
            ok: true,
            stopped,
            needs_reboot,
            message: crate::i18n::t(if stopped {
                "launch.diag.driver.msgDisabledImmediate"
            } else {
                "launch.diag.driver.msgDisabledReboot"
            }),
        });
    }

    DriverOpResult {
        action: "disable".into(),
        ok: all_ok && !items.is_empty(),
        needs_reboot: any_needs_reboot,
        error: if all_ok {
            None
        } else {
            Some(crate::i18n::t("launch.diag.driver.errDisablePartial"))
        },
        items,
    }
}

#[cfg(windows)]
pub fn restore_conflict_drivers_local(names: &[String], dir: &Path) -> DriverOpResult {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE};
    use winreg::RegKey;

    if !crate::native::is_elevated() {
        return DriverOpResult {
            action: "restore".into(),
            ok: false,
            needs_reboot: false,
            error: Some(crate::i18n::t("launch.diag.driver.errNeedAdminRestore")),
            items: Vec::new(),
        };
    }

    let mut store = load_backup_store(dir);
    let targets: Vec<DriverBackupEntry> = if names.is_empty() {
        store.entries.clone()
    } else {
        let Ok(canonical) = canonicalize_whitelist(names) else {
            return DriverOpResult {
                action: "restore".into(),
                ok: false,
                needs_reboot: false,
                error: Some(crate::i18n::t("launch.diag.driver.errRestoreWhitelist")),
                items: Vec::new(),
            };
        };
        store
            .entries
            .iter()
            .filter(|e| canonical.iter().any(|n| n.eq_ignore_ascii_case(&e.name)))
            .cloned()
            .collect()
    };

    if targets.is_empty() {
        return DriverOpResult {
            action: "restore".into(),
            ok: false,
            needs_reboot: false,
            error: Some(crate::i18n::t("launch.diag.driver.errNoBackup")),
            items: Vec::new(),
        };
    }

    let mut items = Vec::new();
    let mut all_ok = true;
    for entry in targets {
        let subkey = format!(r"SYSTEM\CurrentControlSet\Services\{}", entry.name);
        let key = match RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(&subkey, KEY_QUERY_VALUE | KEY_SET_VALUE)
        {
            Ok(k) => k,
            Err(e) => {
                all_ok = false;
                items.push(DriverOpItem {
                    name: entry.name.clone(),
                    ok: false,
                    stopped: false,
                    needs_reboot: false,
                    message: crate::i18n::tf("launch.diag.driver.errOpenReg", &[e.to_string()]),
                });
                continue;
            }
        };

        if let Err(e) = key.set_value("Start", &entry.original_start) {
            all_ok = false;
            items.push(DriverOpItem {
                name: entry.name.clone(),
                ok: false,
                stopped: false,
                needs_reboot: false,
                message: crate::i18n::tf(
                    "launch.diag.driver.errRestoreWrite",
                    &[e.to_string()],
                ),
            });
            continue;
        }
        let readback: Option<u32> = key.get_value("Start").ok();
        if readback != Some(entry.original_start) {
            all_ok = false;
            items.push(DriverOpItem {
                name: entry.name.clone(),
                ok: false,
                stopped: false,
                needs_reboot: false,
                message: crate::i18n::t("launch.diag.driver.errRestoreVerify"),
            });
            continue;
        }

        remove_backup_entry(&mut store, &entry.name);
        let _ = save_backup_store(dir, &store);
        items.push(DriverOpItem {
            name: entry.name.clone(),
            ok: true,
            stopped: false,
            needs_reboot: true,
            message: crate::i18n::tf(
                "launch.diag.driver.msgRestored",
                &[start_type_label(entry.original_start)],
            ),
        });
    }

    DriverOpResult {
        action: "restore".into(),
        ok: all_ok && !items.is_empty(),
        needs_reboot: items.iter().any(|i| i.ok),
        error: if all_ok {
            None
        } else {
            Some(crate::i18n::t("launch.diag.driver.errRestorePartial"))
        },
        items,
    }
}

#[cfg(windows)]
fn is_service_stopped(name: &str) -> bool {
    let Ok(out) = std::process::Command::new("sc")
        .args(["query", name])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = decode_cmd_output(&out.stdout);
    text.lines().any(|line| {
        let upper = line.to_ascii_uppercase();
        upper.contains("STATE") && upper.contains("STOPPED")
    })
}

#[cfg(not(windows))]
pub fn disable_conflict_drivers_local(_names: &[String], _dir: &Path) -> DriverOpResult {
    DriverOpResult {
        action: "disable".into(),
        ok: false,
        needs_reboot: false,
        error: Some(crate::i18n::t("launch.diag.driver.errWindowsOnly")),
        items: Vec::new(),
    }
}

#[cfg(not(windows))]
pub fn restore_conflict_drivers_local(_names: &[String], _dir: &Path) -> DriverOpResult {
    DriverOpResult {
        action: "restore".into(),
        ok: false,
        needs_reboot: false,
        error: Some(crate::i18n::t("launch.diag.driver.errWindowsOnly")),
        items: Vec::new(),
    }
}

// ------------------------------------------------ 仅 debug 构建的零风险模拟后端

#[cfg(debug_assertions)]
const SIM_STATE_FILE: &str = "sim-drivers.json";

#[cfg(debug_assertions)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct SimDriverEntry {
    pub name: String,
    pub start: u32,
    pub running: bool,
}

#[cfg(debug_assertions)]
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct SimDriverState {
    #[serde(default)]
    pub entries: Vec<SimDriverEntry>,
}

/// 仅 debug 构建且显式设置 `TROVEPAL_SIM_DRIVERS=1` 时启用；release 永远不触发模拟逻辑。
#[cfg(debug_assertions)]
pub(super) fn sim_drivers_enabled() -> bool {
    std::env::var("TROVEPAL_SIM_DRIVERS").as_deref() == Ok("1")
}

#[cfg(debug_assertions)]
fn default_sim_state() -> SimDriverState {
    SimDriverState {
        entries: vec![
            SimDriverEntry {
                name: "ACE-BOOT".into(),
                start: 1,
                running: true,
            },
            SimDriverEntry {
                name: "MessageTransfer".into(),
                start: 2,
                running: true,
            },
            SimDriverEntry {
                name: "mxnetfilter".into(),
                start: 1,
                running: true,
            },
        ],
    }
}

#[cfg(debug_assertions)]
pub(super) fn load_or_init_sim_state(dir: &Path) -> SimDriverState {
    let path = dir.join(SIM_STATE_FILE);
    if let Some(state) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<SimDriverState>(&s).ok())
    {
        return state;
    }
    let state = default_sim_state();
    let _ = save_sim_state(dir, &state);
    state
}

#[cfg(debug_assertions)]
fn save_sim_state(dir: &Path, state: &SimDriverState) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| crate::i18n::tf("launch.diag.driver.simErrCreateDir", &[e.to_string()]))?;
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| crate::i18n::tf("launch.diag.driver.simErrSerialize", &[e.to_string()]))?;
    let dst = dir.join(SIM_STATE_FILE);
    let tmp = dir.join(format!("{SIM_STATE_FILE}.tmp"));
    std::fs::write(&tmp, json.as_bytes())
        .map_err(|e| crate::i18n::tf("launch.diag.driver.simErrWrite", &[e.to_string()]))?;
    std::fs::rename(&tmp, &dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        crate::i18n::tf("launch.diag.driver.simErrSave", &[e.to_string()])
    })
}

#[cfg(debug_assertions)]
pub(super) fn sim_disable_drivers(names: &[String], dir: &Path) -> DriverOpResult {
    let canonical = match canonicalize_whitelist(names) {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => {
            return DriverOpResult {
                action: "disable".into(),
                ok: false,
                needs_reboot: false,
                error: Some(crate::i18n::t("launch.diag.driver.errNoneSpecified")),
                items: Vec::new(),
            };
        }
        Err(e) => {
            return DriverOpResult {
                action: "disable".into(),
                ok: false,
                needs_reboot: false,
                error: Some(e),
                items: Vec::new(),
            };
        }
    };

    if let Err(e) = std::fs::create_dir_all(dir) {
        return DriverOpResult {
            action: "disable".into(),
            ok: false,
            needs_reboot: false,
            error: Some(crate::i18n::tf(
                "launch.diag.driver.simErrCreateBackupDir",
                &[e.to_string()],
            )),
            items: Vec::new(),
        };
    }

    let mut state = load_or_init_sim_state(dir);
    let mut store = load_backup_store(dir);
    let mut items = Vec::new();
    let mut all_ok = true;

    for name in &canonical {
        let Some(spec) = canonical_conflict_driver(name) else {
            continue;
        };
        let Some(entry) = state
            .entries
            .iter_mut()
            .find(|e| e.name.eq_ignore_ascii_case(spec.name))
        else {
            all_ok = false;
            items.push(DriverOpItem {
                name: spec.name.to_string(),
                ok: false,
                stopped: false,
                needs_reboot: false,
                message: crate::i18n::t("launch.diag.driver.simMsgNotFound"),
            });
            continue;
        };

        let current_start = entry.start;
        let already_backed_up = store
            .entries
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(spec.name));
        if !already_backed_up && current_start != 4 {
            let reg_file = dir.join(format!("{}.reg", spec.name));
            let reg_content = format!(
                "Windows Registry Editor Version 5.00\r\n; [SIMULATED BACKUP] {}\r\n; Original Start={}\r\n",
                spec.name, current_start
            );
            let reg_backup = std::fs::write(&reg_file, reg_content.as_bytes())
                .ok()
                .map(|_| reg_file.to_string_lossy().to_string());

            record_backup_entry(
                &mut store,
                DriverBackupEntry {
                    name: spec.name.to_string(),
                    label: spec.label(),
                    side_effect: spec.side_effect(),
                    original_start: current_start,
                    disabled_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    reg_backup,
                },
            );
            if let Err(e) = save_backup_store(dir, &store) {
                all_ok = false;
                items.push(DriverOpItem {
                    name: spec.name.to_string(),
                    ok: false,
                    stopped: false,
                    needs_reboot: false,
                    message: crate::i18n::tf("launch.diag.driver.simMsgBackupAbort", &[e]),
                });
                continue;
            }
        }

        entry.start = 4;
        entry.running = false;
        items.push(DriverOpItem {
            name: spec.name.to_string(),
            ok: true,
            stopped: true,
            needs_reboot: false,
            message: crate::i18n::t("launch.diag.driver.simMsgDisabledImmediate"),
        });
    }

    if let Err(e) = save_sim_state(dir, &state) {
        return DriverOpResult {
            action: "disable".into(),
            ok: false,
            needs_reboot: false,
            error: Some(e),
            items,
        };
    }

    DriverOpResult {
        action: "disable".into(),
        ok: all_ok && !items.is_empty(),
        needs_reboot: false,
        error: if all_ok {
            None
        } else {
            Some(crate::i18n::t("launch.diag.driver.simErrDisablePartial"))
        },
        items,
    }
}

#[cfg(debug_assertions)]
pub(super) fn sim_restore_drivers(names: &[String], dir: &Path) -> DriverOpResult {
    let mut state = load_or_init_sim_state(dir);
    let mut store = load_backup_store(dir);
    let targets: Vec<DriverBackupEntry> = if names.is_empty() {
        store.entries.clone()
    } else {
        let Ok(canonical) = canonicalize_whitelist(names) else {
            return DriverOpResult {
                action: "restore".into(),
                ok: false,
                needs_reboot: false,
                error: Some(crate::i18n::t("launch.diag.driver.errRestoreWhitelist")),
                items: Vec::new(),
            };
        };
        store
            .entries
            .iter()
            .filter(|e| canonical.iter().any(|n| n.eq_ignore_ascii_case(&e.name)))
            .cloned()
            .collect()
    };

    if targets.is_empty() {
        return DriverOpResult {
            action: "restore".into(),
            ok: false,
            needs_reboot: false,
            error: Some(crate::i18n::t("launch.diag.driver.errNoBackup")),
            items: Vec::new(),
        };
    }

    let mut items = Vec::new();
    for entry in targets {
        if let Some(sim) = state
            .entries
            .iter_mut()
            .find(|s| s.name.eq_ignore_ascii_case(&entry.name))
        {
            sim.start = entry.original_start;
            sim.running = true;
        }
        remove_backup_entry(&mut store, &entry.name);
        let _ = save_backup_store(dir, &store);
        items.push(DriverOpItem {
            name: entry.name.clone(),
            ok: true,
            stopped: false,
            needs_reboot: true,
            message: crate::i18n::tf(
                "launch.diag.driver.simMsgRestored",
                &[start_type_label(entry.original_start)],
            ),
        });
    }

    if let Err(e) = save_sim_state(dir, &state) {
        return DriverOpResult {
            action: "restore".into(),
            ok: false,
            needs_reboot: true,
            error: Some(e),
            items,
        };
    }

    DriverOpResult {
        action: "restore".into(),
        ok: true,
        needs_reboot: true,
        error: None,
        items,
    }
}
