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
        out.push_str(&format!(
            "=== TrovePal 启动过程抓拍 ({}, {}s) ===\n",
            self.captured_at, self.duration_secs
        ));
        if !self.stop_reason.is_empty() {
            out.push_str(&format!("结束原因: {}\n", self.stop_reason));
        }
        if !self.conclusion.is_empty() {
            out.push_str(&format!("结论: {}\n", self.conclusion));
        }
        out.push_str(&format!(
            "总事件: {} | 命中反作弊/游戏相关: {}\n",
            self.total_events, self.matched_events
        ));
        if let Some(err) = self.error.as_deref() {
            out.push_str(&format!("错误: {err}\n"));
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

/// 解析提权 ETW helper 命令行参数：`--etw-helper <max_secs> <out_json_path> [stop_flag_path]`。
pub fn parse_etw_helper_args() -> Option<(u64, PathBuf, Option<PathBuf>)> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if (args.len() == 3 || args.len() == 4) && args[0] == "--etw-helper" {
        let secs = args[1].parse::<u64>().ok()?.clamp(5, 180);
        let out = PathBuf::from(&args[2]);
        let stop = args.get(3).map(PathBuf::from);
        return Some((secs, out, stop));
    }
    None
}

/// 提权 ETW helper 入口：抓拍完成后把 JSON 写入 `out_path` 并直接退出，不拉起 GUI。
#[cfg(windows)]
pub fn run_etw_helper(max_secs: u64, out_path: &Path, stop_flag: Option<&Path>) -> ! {
    let res = capture_xigncode_etw_local(max_secs, stop_flag);
    let ok = match serde_json::to_string(&res) {
        Ok(json) => {
            if let Some(parent) = out_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(out_path, json).is_ok()
        }
        Err(_) => false,
    };
    std::process::exit(if ok { 0 } else { 1 });
}

#[cfg(not(windows))]
pub fn run_etw_helper(_max_secs: u64, _out_path: &Path, _stop_flag: Option<&Path>) -> ! {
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
            stop_reason: "未能启动".into(),
            conclusion: String::new(),
            status: CaptureStatus::Uncertain,
            total_events: 0,
            matched_events: 0,
            error: Some("无法定位当前程序路径以拉起提权抓拍 helper。".into()),
            lines: Vec::new(),
        };
    };

    let out_path = std::env::temp_dir().join(format!(
        "trovepal-etw-result-{}-{}.json",
        std::process::id(),
        chrono::Local::now().timestamp_millis()
    ));
    let _ = std::fs::remove_file(&out_path);
    let params = match stop_flag {
        Some(sf) => format!(
            "--etw-helper {} \"{}\" \"{}\"",
            secs,
            out_path.display(),
            sf.display()
        ),
        None => format!("--etw-helper {} \"{}\"", secs, out_path.display()),
    };

    match crate::native::runas_wait(&exe, &params) {
        Ok(_) => {
            let result = std::fs::read_to_string(&out_path)
                .ok()
                .and_then(|s| serde_json::from_str::<EtwCaptureResult>(&s).ok())
                .unwrap_or_else(|| EtwCaptureResult {
                    captured_at,
                    duration_secs: 0,
                    stop_reason: "helper 异常退出".into(),
                    conclusion: String::new(),
                    status: CaptureStatus::Uncertain,
                    total_events: 0,
                    matched_events: 0,
                    error: Some("提权抓拍 helper 未返回有效结果。".into()),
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
                stop_reason: "已取消".into(),
                conclusion: String::new(),
                status: CaptureStatus::Uncertain,
                total_events: 0,
                matched_events: 0,
                error: Some("已取消管理员授权，未启动 ETW 抓拍。".into()),
                lines: Vec::new(),
            }
        }
        Err(crate::native::RunAsError::Failed(msg)) => {
            let _ = std::fs::remove_file(&out_path);
            EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: "启动失败".into(),
                conclusion: String::new(),
                status: CaptureStatus::Uncertain,
                total_events: 0,
                matched_events: 0,
                error: Some(format!("拉起提权抓拍 helper 失败：{msg}")),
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
            stop_reason: "权限不足".into(),
            conclusion: String::new(),
            status: CaptureStatus::Uncertain,
            total_events: 0,
            matched_events: 0,
            error: Some("需要管理员权限才能开启 ETW 会话，请以管理员身份运行本工具后重试。".into()),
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
            stop_reason: "启动失败".into(),
            conclusion: String::new(),
            status: CaptureStatus::Uncertain,
            total_events: 0,
            matched_events: 0,
            error: Some(format!("无法创建抓拍目录：{e}")),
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
                stop_reason: "启动失败".into(),
                conclusion: String::new(),
                status: CaptureStatus::Uncertain,
                total_events: 0,
                matched_events: 0,
                error: Some(format!("启动 ETW 会话失败：{}", detail.trim())),
                lines: Vec::new(),
            };
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&temp_dir);
            return EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: "启动失败".into(),
                conclusion: String::new(),
                status: CaptureStatus::Uncertain,
                total_events: 0,
                matched_events: 0,
                error: Some(format!("调用 logman 失败：{e}")),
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
            break "已手动停止抓拍".into();
        }
        if quiet {
            break "加载器和服务已结束，已继续观察 10 秒".into();
        }
        if started.elapsed().as_secs() >= secs {
            break format!("已达到抓拍上限（{secs}s）");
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
        Some(codes) if !codes.is_empty() => result.lines.push(format!(
            "[辅助信息] 近期服务日志 7023（未按 PID 关联）：{}",
            format_code_counts(&codes)
        )),
        None => result.lines.push("[辅助信息] 无法读取系统服务日志".into()),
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
        stop_reason: "不支持的平台".into(),
        conclusion: String::new(),
        status: CaptureStatus::Uncertain,
        total_events: 0,
        matched_events: 0,
        error: Some("ETW 抓拍仅支持 Windows。".into()),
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
            "读取失败".to_string()
        } else if self.service_errors.is_empty() {
            "无".to_string()
        } else {
            format_code_counts(&self.service_errors)
        };
        let app_text = if !self.app_log_available {
            "读取失败".to_string()
        } else if self.app_crashes.is_empty() {
            "无".to_string()
        } else {
            self.app_crashes
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("；")
        };
        format!(
            "=== TrovePal 结论验证 ({}) ===\nTrove_x64.exe 直接启动: {}\nxldr_trove_gl.exe 存在: {}\n近 24h 服务 7023 报错: {}\n近 24h 应用崩溃 1000: {}\n验证结论: {}\n",
            self.checked_at,
            self.trove_exit_info,
            if self.xldr_svc_exists { "是" } else { "否" },
            svc_text,
            app_text,
            self.summary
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
            trove_exit_info: "文件不存在".into(),
            xldr_svc_exists,
            service_log_available,
            app_log_available,
            service_errors,
            app_crashes,
            summary: format!(
                "未找到 {}，请先在 Steam/Glyph 校验游戏文件完整性。",
                trove_exe.display()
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
                        exited_info = Some(format!(
                            "5 秒内退出（退出码 {code} / 0x{:08X}）",
                            code as u32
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
                        exited_info = Some(format!("等待状态失败：{e}"));
                        break;
                    }
                }
            }
            match exited_info {
                Some(info) => (false, info),
                None => (true, "成功存活超过 5 秒（已自动关闭测试进程）".into()),
            }
        }
        Err(e) => (false, format!("启动失败：{e}")),
    };

    let summary = if trove_can_start && !service_errors.is_empty() {
        format!(
            "直接测试中游戏存活 5 秒。近 24 小时系统日志出现 {} 次 xldr_trove_gl 服务报错（{}）。需对照本轮时间，不能据此确定原因。",
            service_errors.len(),
            format_code_counts(&service_errors)
        )
    } else if trove_can_start {
        "直接测试中游戏存活 5 秒，未验证 Glyph 启动流程。若仍无法从 Glyph 进入，建议在 Steam/Glyph 校验完整性后重试。".into()
    } else if !app_crashes.is_empty() {
        format!(
            "直接启动 Trove_x64.exe 失败（{trove_exit_info}），且捕获到应用崩溃：{}。",
            app_crashes[0]
        )
    } else {
        format!(
            "直接启动 Trove_x64.exe 失败（{trove_exit_info}），问题可能涉及游戏本体、运行库或权限，建议校验游戏完整性并检查 Windows 应用程序崩溃日志。"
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
        trove_exit_info: "不支持的平台".into(),
        xldr_svc_exists: false,
        service_log_available: false,
        app_log_available: false,
        service_errors: Vec::new(),
        app_crashes: Vec::new(),
        summary: "验证功能仅支持 Windows。".into(),
    }
}
