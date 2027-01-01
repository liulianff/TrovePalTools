use super::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CaptureStatus {
    #[default]
    Uncertain,
    Running,
    Abnormal,
}

/// 一次 ETW 动态抓拍结果（免装 Procmon64，使用 Windows 内置 logman + Get-WinEvent）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EtwCaptureResult {
    pub captured_at: String,
    pub duration_secs: u64,
    #[serde(default)]
    pub stop_reason: String,
    #[serde(default)]
    pub conclusion: String,
    #[serde(default)]
    pub status: CaptureStatus,
    pub total_events: usize,
    pub matched_events: usize,
    pub error: Option<String>,
    pub lines: Vec<String>,
}

impl EtwCaptureResult {
    pub fn to_report_text(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str(&crate::i18n::tf(
            "launch.diag.etw.reportHeader",
            &[self.captured_at.clone(), self.duration_secs.to_string()],
        ));
        if !self.stop_reason.is_empty() {
            out.push_str(&crate::i18n::tf(
                "launch.diag.etw.stopReason",
                std::slice::from_ref(&self.stop_reason),
            ));
        }
        if !self.conclusion.is_empty() {
            out.push_str(&crate::i18n::tf(
                "launch.diag.etw.conclusionLine",
                std::slice::from_ref(&self.conclusion),
            ));
        }
        out.push_str(&crate::i18n::tf(
            "launch.diag.etw.eventCounts",
            &[self.total_events.to_string(), self.matched_events.to_string()],
        ));
        if let Some(err) = self.error.as_deref() {
            out.push_str(&crate::i18n::tf(
                "launch.diag.etw.errorLine",
                &[err.to_string()],
            ));
        }
        out.push('\n');
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}

#[cfg(windows)]
struct EtwSessionGuard {
    session: String,
    active: bool,
}

#[cfg(windows)]
impl Drop for EtwSessionGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = std::process::Command::new("logman")
                .args(["stop", &self.session, "-ets"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            self.active = false;
        }
    }
}

/// 提权 ETW helper 命令行参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EtwHelperArgs {
    pub secs: u64,
    pub out: PathBuf,
    pub stop: Option<PathBuf>,
    pub lang: String,
}

/// 解析提权 ETW helper 命令行参数：`--etw-helper <max_secs> <out_json_path> [stop_flag_path] [--lang <code>]`。
pub fn parse_etw_helper_args() -> Option<EtwHelperArgs> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 || args[0] != "--etw-helper" {
        return None;
    }
    let secs = args[1].parse::<u64>().ok()?.clamp(5, 180);
    let out = PathBuf::from(&args[2]);
    let mut stop = None;
    let mut lang = crate::i18n::BASE_LANG.to_string();
    let mut idx = 3;
    if idx < args.len() && args[idx] != "--lang" {
        stop = Some(PathBuf::from(&args[idx]));
        idx += 1;
    }
    if idx < args.len() {
        if args[idx] != "--lang" || idx + 2 != args.len() {
            return None;
        }
        lang = args[idx + 1].clone();
    }
    Some(EtwHelperArgs {
        secs,
        out,
        stop,
        lang,
    })
}

/// 提权 ETW helper 入口：抓拍完成后把 JSON 写入 `args.out` 并直接退出，不拉起 GUI。
#[cfg(windows)]
pub fn run_etw_helper(args: &EtwHelperArgs) -> ! {
    crate::i18n::set_language(&args.lang);
    let res = capture_xigncode_etw_local(args.secs, args.stop.as_deref());
    let ok = match serde_json::to_string(&res) {
        Ok(json) => {
            if let Some(parent) = args.out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&args.out, json).is_ok()
        }
        Err(_) => false,
    };
    std::process::exit(if ok { 0 } else { 1 });
}

#[cfg(not(windows))]
pub fn run_etw_helper(_args: &EtwHelperArgs) -> ! {
    std::process::exit(1);
}

/// 动态抓拍 Windows 内置 ETW 事件（进程启动和退出）。
///
/// 会等待 `xldr_Trove_GL_loader_x64.exe` / `xldr_trove_gl.exe` 出现并在两者退出后继续观察 10 秒，
/// 也支持通过 `stop_flag` 文件随时手动停止（最长 `max_secs` 秒兜底）。
/// 主程序无需管理员运行；未提权时会通过 UAC 单独拉起 `--etw-helper` 短命子进程。
#[cfg(windows)]
pub fn capture_xigncode_etw(max_secs: u64, stop_flag: Option<&Path>) -> EtwCaptureResult {
    let secs = max_secs.clamp(5, 180);
    if crate::native::is_elevated() {
        return capture_xigncode_etw_local(secs, stop_flag);
    }

    let captured_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let Ok(exe) = std::env::current_exe() else {
        return EtwCaptureResult {
            captured_at,
            duration_secs: 0,
            stop_reason: crate::i18n::t("launch.diag.etw.reasonFailedToStart"),
            conclusion: String::new(),
            status: CaptureStatus::Uncertain,
            total_events: 0,
            matched_events: 0,
            error: Some(crate::i18n::t("launch.diag.etw.errLocateExe")),
            lines: Vec::new(),
        };
    };

    let out_path = std::env::temp_dir().join(format!(
        "trovepal-etw-result-{}-{}.json",
        std::process::id(),
        chrono::Local::now().timestamp_millis()
    ));
    let _ = std::fs::remove_file(&out_path);
    let lang = crate::i18n::current();
    let params = match stop_flag {
        Some(sf) => format!(
            "--etw-helper {} \"{}\" \"{}\" --lang \"{}\"",
            secs,
            out_path.display(),
            sf.display(),
            lang
        ),
        None => format!(
            "--etw-helper {} \"{}\" --lang \"{}\"",
            secs,
            out_path.display(),
            lang
        ),
    };

    match crate::native::runas_wait(&exe, &params) {
        Ok(_) => {
            let result = std::fs::read_to_string(&out_path)
                .ok()
                .and_then(|s| serde_json::from_str::<EtwCaptureResult>(&s).ok())
                .unwrap_or_else(|| EtwCaptureResult {
                    captured_at,
                    duration_secs: 0,
                    stop_reason: crate::i18n::t("launch.diag.etw.reasonHelperAbnormal"),
                    conclusion: String::new(),
                    status: CaptureStatus::Uncertain,
                    total_events: 0,
                    matched_events: 0,
                    error: Some(crate::i18n::t("launch.diag.etw.errHelperInvalid")),
                    lines: Vec::new(),
                });
            let _ = std::fs::remove_file(&out_path);
            result
        }
        Err(crate::native::RunAsError::Cancelled) => {
            let _ = std::fs::remove_file(&out_path);
            EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: crate::i18n::t("launch.diag.etw.reasonCancelled"),
                conclusion: String::new(),
                status: CaptureStatus::Uncertain,
                total_events: 0,
                matched_events: 0,
                error: Some(crate::i18n::t("launch.diag.etw.errCancelled")),
                lines: Vec::new(),
            }
        }
        Err(crate::native::RunAsError::Failed(msg)) => {
            let _ = std::fs::remove_file(&out_path);
            EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: crate::i18n::t("launch.diag.etw.reasonStartFailed"),
                conclusion: String::new(),
                status: CaptureStatus::Uncertain,
                total_events: 0,
                matched_events: 0,
                error: Some(crate::i18n::tf(
                    "launch.diag.etw.errLaunchHelper",
                    &[msg],
                )),
                lines: Vec::new(),
            }
        }
    }
}

/// 在已提权进程内执行实际的 `logman` + `Get-WinEvent` 动态 ETW 抓拍。
#[cfg(windows)]
fn capture_xigncode_etw_local(max_secs: u64, stop_flag: Option<&Path>) -> EtwCaptureResult {
    let captured_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let secs = max_secs.clamp(5, 180);

    if !crate::native::is_elevated() {
        return EtwCaptureResult {
            captured_at,
            duration_secs: 0,
            stop_reason: crate::i18n::t("launch.diag.etw.reasonNoAdmin"),
            conclusion: String::new(),
            status: CaptureStatus::Uncertain,
            total_events: 0,
            matched_events: 0,
            error: Some(crate::i18n::t("launch.diag.etw.errNoAdmin")),
            lines: Vec::new(),
        };
    }

    let session = format!("TrovePalXC_{}", std::process::id());
    let temp_dir = std::env::temp_dir().join(format!("trovepal-etw-{}", std::process::id()));
    let temp_dir = temp_dir.with_extension(format!("{:016x}", rand::random::<u64>()));
    if let Err(e) = std::fs::create_dir(&temp_dir) {
        return EtwCaptureResult {
            captured_at,
            duration_secs: 0,
            stop_reason: crate::i18n::t("launch.diag.etw.reasonStartFailed"),
            conclusion: String::new(),
            status: CaptureStatus::Uncertain,
            total_events: 0,
            matched_events: 0,
            error: Some(crate::i18n::tf(
                "launch.diag.etw.errCreateDir",
                &[e.to_string()],
            )),
            lines: Vec::new(),
        };
    }
    let etl_path = temp_dir.join("trace.etl");
    let mut window = super::timeline::Window::new();
    let start_out = std::process::Command::new("logman")
        .args([
            "start",
            &session,
            "-p",
            "Microsoft-Windows-Kernel-Process",
            "0x10",
            "4",
            "-ft",
            "1",
            "-o",
            &etl_path.to_string_lossy(),
            "-ets",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    match start_out {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let msg = decode_cmd_output(&out.stderr);
            let fallback = decode_cmd_output(&out.stdout);
            let detail = if !msg.trim().is_empty() {
                msg
            } else {
                fallback
            };
            let _ = std::fs::remove_dir_all(&temp_dir);
            return EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: crate::i18n::t("launch.diag.etw.reasonStartFailed"),
                conclusion: String::new(),
                status: CaptureStatus::Uncertain,
                total_events: 0,
                matched_events: 0,
                error: Some(crate::i18n::tf(
                    "launch.diag.etw.errStartSession",
                    &[detail.trim().to_string()],
                )),
                lines: Vec::new(),
            };
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&temp_dir);
            return EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: crate::i18n::t("launch.diag.etw.reasonStartFailed"),
                conclusion: String::new(),
                status: CaptureStatus::Uncertain,
                total_events: 0,
                matched_events: 0,
                error: Some(crate::i18n::tf(
                    "launch.diag.etw.errCallLogman",
                    &[e.to_string()],
                )),
                lines: Vec::new(),
            };
        }
    }

    let mut guard = EtwSessionGuard {
        session: session.clone(),
        active: true,
    };

    let started = std::time::Instant::now();
    let stop_reason = loop {
        let quiet = window.poll();
        if stop_flag.is_some_and(Path::exists) {
            break crate::i18n::t("launch.diag.etw.reasonManualStop");
        }
        if quiet {
            break crate::i18n::t("launch.diag.etw.reasonQuietStop");
        }
        if started.elapsed().as_secs() >= secs {
            break crate::i18n::tf("launch.diag.etw.reasonMaxSecs", &[secs.to_string()]);
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    };
    let mut result = EtwCaptureResult {
        captured_at,
        duration_secs: started.elapsed().as_secs(),
        stop_reason,
        conclusion: String::new(),
        status: CaptureStatus::Uncertain,
        total_events: 0,
        matched_events: 0,
        error: None,
        lines: Vec::new(),
    };
    let stopped = std::process::Command::new("logman")
        .args(["stop", &session, "-ets"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|out| out.status.success());
    guard.active = !stopped;
    drop(guard);
    window.finish(&mut result, &etl_path, stopped);
    match query_xldr_7023_errors(started.elapsed().as_secs()) {
        Some(codes) if !codes.is_empty() => result.lines.push(crate::i18n::tf(
            "launch.diag.etw.aux7023",
            &[format_code_counts(&codes)],
        )),
        None => result
            .lines
            .push(crate::i18n::t("launch.diag.etw.aux7023Fail")),
        _ => {}
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
    result
}

#[cfg(not(windows))]
pub fn capture_xigncode_etw(max_secs: u64, _stop_flag: Option<&Path>) -> EtwCaptureResult {
    EtwCaptureResult {
        captured_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        duration_secs: max_secs,
        stop_reason: crate::i18n::t("launch.diag.etw.reasonUnsupported"),
        conclusion: String::new(),
        status: CaptureStatus::Uncertain,
        total_events: 0,
        matched_events: 0,
        error: Some(crate::i18n::t("launch.diag.etw.errWindowsOnly")),
        lines: Vec::new(),
    }
}

/// 「验证结论」结果：安全验证 Trove_x64.exe 本体能否直接启动，并动态对照系统/应用日志错误码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyConclusionResult {
    pub checked_at: String,
    pub trove_can_start: bool,
    pub trove_exit_info: String,
    pub xldr_svc_exists: bool,
    pub service_log_available: bool,
    pub app_log_available: bool,
    pub service_errors: Vec<String>,
    pub app_crashes: Vec<String>,
    pub summary: String,
}

impl VerifyConclusionResult {
    pub fn to_report_text(&self) -> String {
        let svc_text = if !self.service_log_available {
            crate::i18n::t("launch.diag.verify.readFail")
        } else if self.service_errors.is_empty() {
            crate::i18n::t("launch.diag.verify.none")
        } else {
            format_code_counts(&self.service_errors)
        };
        let app_text = if !self.app_log_available {
            crate::i18n::t("launch.diag.verify.readFail")
        } else if self.app_crashes.is_empty() {
            crate::i18n::t("launch.diag.verify.none")
        } else {
            self.app_crashes
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(&crate::i18n::t("launch.diag.semiSep"))
        };
        crate::i18n::tf(
            "launch.diag.verify.reportHeader",
            &[
                self.checked_at.clone(),
                self.trove_exit_info.clone(),
                crate::i18n::t(if self.xldr_svc_exists {
                    "launch.diag.yes"
                } else {
                    "launch.diag.no"
                }),
                svc_text,
                app_text,
                self.summary.clone(),
            ],
        )
    }
}

/// 验证结论：尝试直接启动 `Trove_x64.exe`（最多观察 5 秒后自动结束测试进程），
/// 结合 `xldr_trove_gl.exe` 与近 24h 动态提取的 System/Application 错误码给出客观验证结果。
#[cfg(windows)]
pub fn verify_conclusion(game_dir: &str) -> VerifyConclusionResult {
    let checked_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let trove_exe = Path::new(game_dir).join("Trove_x64.exe");
    let xldr_svc_exists =
        Path::new(r"C:\Program Files\Common Files\Wellbia.com\xldr_trove_gl.exe").is_file();
    let service_errors = query_xldr_7023_errors(86_400);
    let app_crashes = query_app_crash_events(86_400);
    let service_log_available = service_errors.is_some();
    let app_log_available = app_crashes.is_some();
    let service_errors = service_errors.unwrap_or_default();
    let app_crashes = app_crashes.unwrap_or_default();

    if !trove_exe.is_file() {
        return VerifyConclusionResult {
            checked_at,
            trove_can_start: false,
            trove_exit_info: crate::i18n::t("launch.diag.verify.fileMissing"),
            xldr_svc_exists,
            service_log_available,
            app_log_available,
            service_errors,
            app_crashes,
            summary: crate::i18n::tf(
                "launch.diag.verify.fileMissingSummary",
                &[trove_exe.display().to_string()],
            ),
        };
    }

    let (trove_can_start, trove_exit_info) = match std::process::Command::new(&trove_exe)
        .current_dir(game_dir)
        .spawn()
    {
        Ok(mut child) => {
            let start = std::time::Instant::now();
            let wait_for = std::time::Duration::from_secs(5);
            let mut exited_info: Option<String> = None;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let code = status.code().unwrap_or(-1);
                        exited_info = Some(crate::i18n::tf(
                            "launch.diag.verify.exitedWithin5s",
                            &[code.to_string(), format!("{:08X}", code as u32)],
                        ));
                        break;
                    }
                    Ok(None) => {
                        if start.elapsed() >= wait_for {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                    Err(e) => {
                        exited_info = Some(crate::i18n::tf(
                            "launch.diag.verify.waitFail",
                            &[e.to_string()],
                        ));
                        break;
                    }
                }
            }
            match exited_info {
                Some(info) => (false, info),
                None => (true, crate::i18n::t("launch.diag.verify.survived5s")),
            }
        }
        Err(e) => (
            false,
            crate::i18n::tf("launch.diag.verify.spawnFail", &[e.to_string()]),
        ),
    };

    let summary = if trove_can_start && !service_errors.is_empty() {
        crate::i18n::tf(
            "launch.diag.verify.summarySurvivedWithErrors",
            &[
                service_errors.len().to_string(),
                format_code_counts(&service_errors),
            ],
        )
    } else if trove_can_start {
        crate::i18n::t("launch.diag.verify.summarySurvived")
    } else if !app_crashes.is_empty() {
        crate::i18n::tf(
            "launch.diag.verify.summaryFailedWithCrash",
            &[trove_exit_info.clone(), app_crashes[0].clone()],
        )
    } else {
        crate::i18n::tf(
            "launch.diag.verify.summaryFailed",
            std::slice::from_ref(&trove_exit_info),
        )
    };

    VerifyConclusionResult {
        checked_at,
        trove_can_start,
        trove_exit_info,
        xldr_svc_exists,
        service_log_available,
        app_log_available,
        service_errors,
        app_crashes,
        summary,
    }
}

#[cfg(not(windows))]
pub fn verify_conclusion(_game_dir: &str) -> VerifyConclusionResult {
    VerifyConclusionResult {
        checked_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        trove_can_start: false,
        trove_exit_info: crate::i18n::t("launch.diag.etw.reasonUnsupported"),
        xldr_svc_exists: false,
        service_log_available: false,
        app_log_available: false,
        service_errors: Vec::new(),
        app_crashes: Vec::new(),
        summary: crate::i18n::t("launch.diag.verify.windowsOnly"),
    }
}
