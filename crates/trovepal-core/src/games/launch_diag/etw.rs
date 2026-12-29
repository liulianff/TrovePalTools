use super::*;

/// 一次 ETW 动态抓拍结果（免装 Procmon64，使用 Windows 内置 logman + tracerpt）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EtwCaptureResult {
    pub captured_at: String,
    pub duration_secs: u64,
    #[serde(default)]
    pub stop_reason: String,
    #[serde(default)]
    pub conclusion: String,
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

/// 动态抓拍 Windows 内置 ETW 事件（进程/文件/注册表）。
///
/// 会等待 `xldr_Trove_GL_loader_x64.exe` / `xldr_trove_gl.exe` 出现并自动在其退出后结束，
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
        Some(sf) => format!("--etw-helper {} \"{}\" \"{}\"", secs, out_path.display(), sf.display()),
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
                total_events: 0,
                matched_events: 0,
                error: Some(format!("拉起提权抓拍 helper 失败：{msg}")),
                lines: Vec::new(),
            }
        }
    }
}

/// 在已提权进程内执行实际的 `logman` + `tracerpt` 动态 ETW 抓拍。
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
            total_events: 0,
            matched_events: 0,
            error: Some("需要管理员权限才能开启 ETW 会话，请以管理员身份运行本工具后重试。".into()),
            lines: Vec::new(),
        };
    }

    let session = format!("TrovePalXC_{}", std::process::id());
    let temp_dir = std::env::temp_dir().join(format!("trovepal-etw-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let etl_path = temp_dir.join("trace.etl");
    let csv_path = temp_dir.join("trace.csv");
    let _ = std::fs::remove_file(&etl_path);
    let _ = std::fs::remove_file(&csv_path);

    // 清理可能残留的同名会话
    let _ = std::process::Command::new("logman")
        .args(["stop", &session, "-ets"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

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
            let detail = if !msg.trim().is_empty() { msg } else { fallback };
            let _ = std::fs::remove_dir_all(&temp_dir);
            return EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: "启动失败".into(),
                conclusion: String::new(),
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

    // 仅采集轻量级的 Kernel-Process（启动/退出），避免全局 File/Registry 造成几十 MB ETL 让 tracerpt 卡死。

    // 动态等待：支持手动停止、检测到加载器/服务退出自动停止、游戏启动后自动停止，以及 max_secs 超时兜底。
    let started = std::time::Instant::now();
    let max_dur = std::time::Duration::from_secs(secs);
    let mut saw_loader = false;
    let mut loader_exit_at: Option<std::time::Instant> = None;
    let mut trove_seen_at: Option<std::time::Instant> = None;
    let mut stop_reason = format!("达到最长抓拍时长（{secs}s），自动停止");

    // 同步记录进程状态时间线，确保即使 ETW 解析异常也能直接看到完整启动链路。
    let mut timeline: Vec<String> = Vec::new();
    let mut saw_xldr_loader = false;
    let mut saw_xldr_svc = false;
    let mut saw_trove = false;
    let mut prev_xldr_loader = false;
    let mut prev_xldr_svc = false;
    let mut prev_trove = false;
    let mut prev_crash = false;

    loop {
        if let Some(sf) = stop_flag {
            if sf.exists() {
                stop_reason = "已手动停止抓拍".into();
                break;
            }
        }
        if started.elapsed() >= max_dur {
            break;
        }

        let cur_xldr_loader = crate::native::is_running(&["xldr_Trove_GL_loader_x64.exe"]);
        let cur_xldr_svc = crate::native::is_running(&["xldr_trove_gl.exe"]);
        let cur_trove = crate::native::is_running(&["Trove_x64.exe"]);
        let cur_crash = crate::native::is_running(&["CrashHandler.exe"]);

        if cur_xldr_loader { saw_xldr_loader = true; }
        if cur_xldr_svc { saw_xldr_svc = true; }
        if cur_trove { saw_trove = true; }

        let now_tag = chrono::Local::now().format("%H:%M:%S%.3f");
        if cur_xldr_loader != prev_xldr_loader {
            timeline.push(format!(
                "[{now_tag}] {} xldr_Trove_GL_loader_x64.exe",
                if cur_xldr_loader { "启动" } else { "退出" }
            ));
            prev_xldr_loader = cur_xldr_loader;
        }
        if cur_xldr_svc != prev_xldr_svc {
            timeline.push(format!(
                "[{now_tag}] {} xldr_trove_gl.exe（系统服务）",
                if cur_xldr_svc { "启动" } else { "退出" }
            ));
            prev_xldr_svc = cur_xldr_svc;
        }
        if cur_trove != prev_trove {
            timeline.push(format!(
                "[{now_tag}] {} Trove_x64.exe",
                if cur_trove { "启动" } else { "退出" }
            ));
            prev_trove = cur_trove;
        }
        if cur_crash != prev_crash {
            timeline.push(format!(
                "[{now_tag}] {} CrashHandler.exe",
                if cur_crash { "启动" } else { "退出" }
            ));
            prev_crash = cur_crash;
        }

        let loader_alive = cur_xldr_loader || cur_xldr_svc;
        let trove_alive = cur_trove;

        if loader_alive {
            saw_loader = true;
            loader_exit_at = None;
        }
        if trove_alive {
            let since = *trove_seen_at.get_or_insert_with(std::time::Instant::now);
            if saw_loader && since.elapsed() >= std::time::Duration::from_secs(2) {
                stop_reason = "检测到 Trove_x64.exe 已成功启动，自动停止".into();
                break;
            }
        } else {
            trove_seen_at = None;
        }

        if saw_loader && !loader_alive && !trove_alive {
            let since = *loader_exit_at.get_or_insert_with(std::time::Instant::now);
            if since.elapsed() >= std::time::Duration::from_millis(1200) {
                stop_reason = "检测到加载器/反作弊服务已退出，自动停止".into();
                break;
            }
        }

        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    let elapsed_secs = started.elapsed().as_secs();
    let recent_codes = query_xldr_7023_errors(elapsed_secs + 5);
    let conclusion = build_capture_conclusion(saw_xldr_loader, saw_xldr_svc, saw_trove, &recent_codes);

    // 显式停止后再用 tracerpt 转 CSV（确保文件 flush 完成）
    let _ = std::process::Command::new("logman")
        .args(["stop", &session, "-ets"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    guard.active = false;

    let tr_child = std::process::Command::new("tracerpt")
        .args([
            &etl_path.to_string_lossy(),
            "-o",
            &csv_path.to_string_lossy(),
            "-of",
            "CSV",
            "-y",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();

    let result = match tr_child {
        Ok(mut child) => {
            let wait_start = std::time::Instant::now();
            let timeout = std::time::Duration::from_secs(20);
            let mut timed_out = false;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        if status.success() && csv_path.is_file() {
                            break;
                        }
                        timed_out = false;
                        break;
                    }
                    Ok(None) => {
                        if wait_start.elapsed() >= timeout {
                            let _ = child.kill();
                            let _ = child.wait();
                            timed_out = true;
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                    Err(_) => break,
                }
            }
            if timed_out {
                EtwCaptureResult {
                    captured_at,
                    duration_secs: elapsed_secs,
                    stop_reason,
                    conclusion,
                    total_events: 0,
                    matched_events: timeline.len(),
                    error: Some("解析 ETL 超时（>20s），已自动终止 tracerpt。".into()),
                    lines: timeline,
                }
            } else if csv_path.is_file() {
                let bytes = std::fs::read(&csv_path).unwrap_or_default();
                let text = decode_cmd_output(&bytes);
                let (total, matched, etw_lines) = filter_etw_csv_lines(&text, 40);
                let mut combined = timeline.clone();
                if !etw_lines.is_empty() {
                    if !combined.is_empty() {
                        combined.push("--- ETW 明细 ---".into());
                    }
                    combined.extend(etw_lines);
                }
                let final_matched = matched.max(timeline.len());
                EtwCaptureResult {
                    captured_at,
                    duration_secs: elapsed_secs,
                    stop_reason,
                    conclusion,
                    total_events: total,
                    matched_events: final_matched,
                    error: None,
                    lines: combined,
                }
            } else {
                EtwCaptureResult {
                    captured_at,
                    duration_secs: elapsed_secs,
                    stop_reason,
                    conclusion,
                    total_events: 0,
                    matched_events: timeline.len(),
                    error: Some("解析 ETL 失败（未生成 CSV）。".into()),
                    lines: timeline,
                }
            }
        }
        Err(e) => EtwCaptureResult {
            captured_at,
            duration_secs: elapsed_secs,
            stop_reason,
            conclusion,
            total_events: 0,
            matched_events: timeline.len(),
            error: Some(format!("调用 tracerpt 失败：{e}")),
            lines: timeline,
        },
    };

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
    pub service_errors: Vec<String>,
    pub app_crashes: Vec<String>,
    pub summary: String,
}

impl VerifyConclusionResult {
    pub fn to_report_text(&self) -> String {
        let svc_text = if self.service_errors.is_empty() {
            "无".to_string()
        } else {
            format_code_counts(&self.service_errors)
        };
        let app_text = if self.app_crashes.is_empty() {
            "无".to_string()
        } else {
            self.app_crashes.iter().take(3).cloned().collect::<Vec<_>>().join("；")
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

    if !trove_exe.is_file() {
        return VerifyConclusionResult {
            checked_at,
            trove_can_start: false,
            trove_exit_info: "文件不存在".into(),
            xldr_svc_exists,
            service_errors,
            app_crashes,
            summary: format!("未找到 {}，请先在 Steam/Glyph 校验游戏文件完整性。", trove_exe.display()),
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
            "结论成立：Trove_x64.exe 本体可正常启动，而近 24 小时系统日志出现 {} 次 xldr_trove_gl 服务报错（{}）。问题出在反作弊服务未能拉起游戏，建议将本报告提交给 Gamigo / Trove 客服排查。",
            service_errors.len(),
            format_code_counts(&service_errors)
        )
    } else if trove_can_start {
        "Trove_x64.exe 本体可正常启动，近 24 小时未见 xldr_trove_gl 服务 7023 报错。若仍无法从 Glyph 进入，建议在 Steam/Glyph 校验完整性后重试。".into()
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
        service_errors: Vec::new(),
        app_crashes: Vec::new(),
        summary: "验证功能仅支持 Windows。".into(),
    }
}

fn build_capture_conclusion(
    saw_xldr_loader: bool,
    saw_xldr_svc: bool,
    saw_trove: bool,
    service_errors: &[String],
) -> String {
    if saw_trove {
        return "启动链路正常：已检测到 Trove_x64.exe 成功启动。".into();
    }
    if saw_xldr_svc && !service_errors.is_empty() {
        return format!(
            "C:\\Program Files\\Common Files\\Wellbia.com\\xldr_trove_gl.exe 服务异常停止（{}），退出后无法拉起游戏 Trove_x64.exe 程序，请验证该问题。",
            format_code_counts(service_errors)
        );
    }
    if saw_xldr_svc {
        return r"C:\Program Files\Common Files\Wellbia.com\xldr_trove_gl.exe 退出后无法拉起游戏 Trove_x64.exe 程序，请验证该问题。".into();
    }
    if saw_xldr_loader {
        return "xldr_Trove_GL_loader_x64.exe 退出后未能拉起游戏 Trove_x64.exe 程序，请验证反作弊加载器与系统日志。".into();
    }
    "抓拍期间未检测到加载器或游戏进程启动，请确认允许管理员授权后已在 Glyph 点击「游玩」。".into()
}

/// 从 `tracerpt` 输出的 CSV 文本中解析表头并筛选与反作弊/游戏相关的行，
/// 格式化为人类可读摘要，返回 `(总行数, 命中数, 最后 max_lines 条)`。
pub(super) fn filter_etw_csv_lines(csv: &str, max_lines: usize) -> (usize, usize, Vec<String>) {
    let mut total = 0usize;
    let mut matches = Vec::new();
    let mut col_idx = EtwColumns::default();
    let mut header_parsed = false;

    for line in csv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !header_parsed {
            let fields = parse_csv_fields(trimmed);
            if fields
                .first()
                .map(|s| s.eq_ignore_ascii_case("Event Name"))
                .unwrap_or(false)
            {
                col_idx = EtwColumns::from_header(&fields);
                header_parsed = true;
                continue;
            }
            header_parsed = true;
        }

        total += 1;
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("xldr_trove_gl")
            || lower.contains("xldr_trove")
            || lower.contains("trove_x64")
            || lower.contains("xhunter")
            || lower.contains("wellbia")
            || lower.contains("xigncode")
        {
            let fields = parse_csv_fields(trimmed);
            matches.push(format_etw_row(&fields, &col_idx));
        }
    }
    let matched = matches.len();
    let start = matched.saturating_sub(max_lines);
    (total, matched, matches[start..].to_vec())
}

#[derive(Debug, Default)]
struct EtwColumns {
    event_name: Option<usize>,
    event_type: Option<usize>,
    event_id: Option<usize>,
    pid: Option<usize>,
    user_data_start: Option<usize>,
}

impl EtwColumns {
    fn from_header(headers: &[String]) -> Self {
        let mut c = Self::default();
        for (i, h) in headers.iter().enumerate() {
            match h.trim().to_ascii_lowercase().as_str() {
                "event name" => c.event_name = Some(i),
                "type" => c.event_type = Some(i),
                "event id" => c.event_id = Some(i),
                "process id" | "pid" => c.pid = Some(i),
                "user data" => c.user_data_start = Some(i),
                _ => {}
            }
        }
        c
    }
}

fn format_etw_row(fields: &[String], cols: &EtwColumns) -> String {
    let ev_name = cols
        .event_name
        .and_then(|i| fields.get(i))
        .map(String::as_str)
        .unwrap_or("");
    let ev_type = cols
        .event_type
        .and_then(|i| fields.get(i))
        .map(String::as_str)
        .unwrap_or("");
    let ev_id = cols
        .event_id
        .and_then(|i| fields.get(i))
        .map(String::as_str)
        .unwrap_or("");

    let label = match (ev_name.to_ascii_lowercase().as_str(), ev_id.trim()) {
        (n, "1") if n.contains("kernel-process") => "进程启动".to_string(),
        (n, "2") if n.contains("kernel-process") => "进程退出".to_string(),
        (n, _) if n.contains("kernel-process") => format!("进程({ev_id})"),
        (n, _) if n.contains("kernel-file") => {
            if !ev_type.is_empty() && ev_type != "win:Info" {
                format!("文件/{ev_type}")
            } else {
                format!("文件({ev_id})")
            }
        }
        (n, _) if n.contains("kernel-registry") => {
            if !ev_type.is_empty() && ev_type != "win:Info" {
                format!("注册表/{ev_type}")
            } else {
                format!("注册表({ev_id})")
            }
        }
        _ => {
            if !ev_name.is_empty() {
                ev_name.to_string()
            } else {
                "事件".to_string()
            }
        }
    };

    let pid_part = cols
        .pid
        .and_then(|i| fields.get(i))
        .map(|raw| {
            let s = raw.trim();
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                u32::from_str_radix(hex, 16)
                    .map(|v| format!("PID={v}"))
                    .unwrap_or_else(|_| format!("PID={s}"))
            } else if !s.is_empty() {
                format!("PID={s}")
            } else {
                String::new()
            }
        })
        .unwrap_or_default();

    let payload_start = cols.user_data_start.unwrap_or_else(|| fields.len().saturating_sub(1));
    let payload: Vec<&str> = fields
        .iter()
        .skip(payload_start)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.starts_with("{00000000-"))
        .collect();
    let data = payload.join(" | ");
    let data_capped: String = data.chars().take(480).collect();

    let mut parts = vec![format!("[{label}]")];
    if !pid_part.is_empty() {
        parts.push(pid_part);
    }
    if !data_capped.is_empty() {
        parts.push(data_capped);
    }
    parts.join(" ")
}

fn parse_csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if in_quotes => {
                if chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            }
            '"' => in_quotes = true,
            ',' if !in_quotes => {
                fields.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

