use super::*;
use crate::native::ProcInfo;
use chrono::{DateTime, FixedOffset};
use std::time::{Duration, Instant};

const GAME: &str = "trove_x64.exe";
const LOADER: &str = "xldr_trove_gl_loader_x64.exe";
const SERVICE: &str = "xldr_trove_gl.exe";
const NAMES: &[&str] = &[
    GAME,
    LOADER,
    SERVICE,
    "glyphclientapp.exe",
    "glyphclient.exe",
    "glyphcrashhandler64.exe",
    "glyph.exe",
    "steam.exe",
    "services.exe",
];

fn relevant(name: &str) -> bool {
    NAMES.iter().any(|n| name.eq_ignore_ascii_case(n))
}

#[derive(serde::Deserialize)]
struct Trace {
    total: usize,
    events: Vec<Event>,
}

#[derive(serde::Deserialize)]
struct Event {
    time: String,
    created: String,
    name: String,
    pid: u32,
    start: bool,
    parent: Option<u32>,
    session: Option<u32>,
    code: Option<u32>,
}

impl Event {
    fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    fn same_process(&self, other: &Self) -> bool {
        self.pid == other.pid && self.created == other.created
    }
}

fn code(value: Option<u32>) -> String {
    value.map_or_else(|| "未知".into(), |v| format!("0x{v:08X} ({v})"))
}

fn number(value: Option<u32>) -> String {
    value.map_or_else(|| "?".into(), |v| v.to_string())
}

fn describe(p: &ProcInfo) -> String {
    format!("{} PID={} PPID={}", p.exe_file, p.pid, p.parent)
}

fn snapshot() -> Vec<ProcInfo> {
    crate::native::snapshot_processes()
        .into_iter()
        .filter(|p| relevant(&p.exe_file))
        .collect()
}

// Snapshots only control the capture window and supply context when ETL is unavailable.
pub(super) struct Window {
    initial: Vec<ProcInfo>,
    last: Vec<ProcInfo>,
    changes: Vec<String>,
    observed: Vec<(u32, bool)>,
    seen: bool,
    quiet: Option<Instant>,
}

impl Window {
    pub fn new() -> Self {
        let initial = snapshot();
        Self {
            last: initial.clone(),
            initial,
            changes: vec![],
            observed: vec![],
            seen: false,
            quiet: None,
        }
    }

    pub fn poll(&mut self) -> bool {
        let current = snapshot();
        let mut busy = false;
        for p in &current {
            if !self.last.iter().any(|old| old.pid == p.pid) {
                self.observed.push((p.pid, true));
                self.changes.push(format!(
                    "[{}] 快照出现 {}",
                    chrono::Local::now().format("%T%.3f"),
                    describe(p)
                ));
            }
            if self.initial.iter().any(|old| old.pid == p.pid) {
                continue;
            }
            if p.exe_file.eq_ignore_ascii_case(LOADER) || p.exe_file.eq_ignore_ascii_case(SERVICE) {
                self.seen = true;
                busy = true;
            }
        }
        for p in &self.last {
            if !current.iter().any(|new| new.pid == p.pid) {
                self.observed.push((p.pid, false));
                self.changes.push(format!(
                    "[{}] 快照消失 {} 退出码未知",
                    chrono::Local::now().format("%T%.3f"),
                    describe(p)
                ));
            }
        }
        self.last = current;
        if busy {
            self.quiet = None;
        }
        self.seen
            && !busy
            && self.quiet.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(10)
    }

    pub fn finish(self, result: &mut EtwCaptureResult, path: &Path, stopped: bool) {
        for p in &self.initial {
            result.lines.push(format!("[抓拍前] {}", describe(p)));
        }
        let trace = if stopped {
            read_trace(path, NAMES)
        } else {
            Err("ETW 会话未正常结束".into())
        };
        match trace {
            Ok(mut trace) => {
                result.total_events = trace.total;
                result.matched_events = trace.events.len();
                let missing = self.observed.iter().any(|&(pid, start)| {
                    !trace
                        .events
                        .iter()
                        .any(|e| e.pid == pid && e.start == start)
                });
                let analysis = analyze(
                    &mut trace.events,
                    &self.initial,
                    &self.last,
                    &mut result.lines,
                );
                match analysis {
                    Ok((status, text)) if !missing => {
                        result.status = status;
                        result.conclusion = text;
                    }
                    other => {
                        result.error = Some(
                            other
                                .err()
                                .unwrap_or_else(|| "ETW 事件不完整，已附加快照供对照".into()),
                        );
                        result.lines.push("--- 补充快照（不计入事件数） ---".into());
                        result.lines.extend(self.changes);
                    }
                }
            }
            Err(err) => {
                result.error = Some(format!("{err}，仅展示快照，无法确定退出码。"));
                result.lines.extend(self.changes);
            }
        }
        for p in self.last.iter().filter(|p| {
            [GAME, LOADER, SERVICE]
                .iter()
                .any(|n| p.exe_file.eq_ignore_ascii_case(n))
        }) {
            result
                .lines
                .push(format!("[结束时仍在运行] {}", describe(p)));
        }
    }
}

fn read_trace(path: &Path, names: &[&str]) -> Result<Trace, String> {
    let output = path.with_extension("json");
    let shell = PathBuf::from(std::env::var_os("SystemRoot").ok_or("缺少系统目录")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = std::process::Command::new(shell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("read_trace.ps1"),
        ])
        .env("TROVEPAL_TRACE_NAMES", names.join(";"))
        .env("TROVEPAL_TRACE_PATH", path)
        .env("TROVEPAL_TRACE_OUTPUT", &output)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("无法启动 ETL 解析器：{e}"))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if !status.success() {
                return Err(format!("读取 ETL 失败（{status}）"));
            }
            break;
        }
        if start.elapsed() > Duration::from_secs(25) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("解析 ETL 超时".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let bytes = std::fs::read(output).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| format!("ETL 事件字段异常：{e}"))
}

fn analyze(
    events: &mut [Event],
    initial: &[ProcInfo],
    last: &[ProcInfo],
    lines: &mut Vec<String>,
) -> Result<(CaptureStatus, String), String> {
    let parse = |e: &Event| DateTime::<FixedOffset>::parse_from_rfc3339(&e.time);
    events.sort_by_cached_key(|e| parse(e).ok());
    let mut origin = None;
    for (index, e) in events.iter().enumerate() {
        let t = parse(e).map_err(|err| err.to_string())?;
        let elapsed = (t - *origin.get_or_insert(t)).num_milliseconds();
        let context = if e.start {
            Some(e)
        } else {
            events[..index]
                .iter()
                .rev()
                .find(|s| s.start && s.same_process(e))
        };
        let prior = initial.iter().find(|p| p.pid == e.pid && e.is(&p.exe_file));
        let parent = context
            .and_then(|s| s.parent)
            .or_else(|| prior.map(|p| p.parent));
        let parent_name = events[..index]
            .iter()
            .rev()
            .find(|p| p.start && Some(p.pid) == parent)
            .map(|p| p.name.as_str())
            .or_else(|| {
                initial
                    .iter()
                    .find(|p| Some(p.pid) == parent)
                    .map(|p| p.exe_file.as_str())
            })
            .unwrap_or("未知");
        let action = if e.start { "启动" } else { "退出" };
        let exit = if e.start {
            String::new()
        } else {
            let duration = context
                .and_then(|p| parse(p).ok())
                .map(|start| format!(" 存活 {}ms", (t - start).num_milliseconds()))
                .unwrap_or_default();
            format!(" ExitCode={}{}", code(e.code), duration)
        };
        lines.push(format!(
            "[{} +{elapsed}ms] {action} {} PID={} PPID={} ({parent_name}) Session={}{}",
            t.format("%T%.3f"),
            e.name,
            e.pid,
            number(parent),
            number(context.and_then(|s| s.session)),
            exit
        ));
    }
    Ok(diagnose(events, last))
}

fn diagnose(events: &[Event], last: &[ProcInfo]) -> (CaptureStatus, String) {
    use CaptureStatus::*;
    let starts = |name: &str| {
        events
            .iter()
            .filter(|e| e.start && e.is(name))
            .collect::<Vec<_>>()
    };
    let games = starts(GAME);
    let loaders = starts(LOADER);
    let services = starts(SERVICE);
    if games.len() > 1 || loaders.len() > 1 || services.len() > 1 {
        return (
            Uncertain,
            "记录到多次启动，请按 PID 分别对照，建议每次只抓拍一次游玩。".into(),
        );
    }
    let exit = |p: &Event| events.iter().find(|e| !e.start && e.same_process(p));
    if let Some(game) = games.first() {
        if let Some(end) = exit(game) {
            let status = if end.code.is_some_and(|c| c != 0) {
                Abnormal
            } else {
                Uncertain
            };
            return (
                status,
                format!(
                    "游戏进程已创建，随后在抓拍期间退出，退出码 {}。",
                    code(end.code)
                ),
            );
        }
    }
    for (group, label) in [(&loaders, "加载器"), (&services, "反作弊服务")] {
        if let Some(end) = group.first().and_then(|p| exit(p)) {
            if end.code.is_some_and(|c| c != 0) {
                let game = if games.is_empty() {
                    "未记录到游戏启动"
                } else {
                    "已记录到游戏启动"
                };
                return (
                    Abnormal,
                    format!(
                        "{label}非零退出，退出码 {}。{game}，请结合时间线排查。",
                        code(end.code)
                    ),
                );
            }
        }
    }
    if let Some(game) = games.first() {
        if !last
            .iter()
            .any(|p| p.pid == game.pid && p.exe_file.eq_ignore_ascii_case(GAME))
        {
            return (
                Uncertain,
                "记录到游戏启动，但结束时未确认进程存活，缺少退出事件。".into(),
            );
        }
        if !loaders.first().is_some_and(|p| Some(p.pid) == game.parent) {
            return (
                Uncertain,
                "游戏正在运行，未确认其父进程为本轮加载器。".into(),
            );
        }
        if loaders
            .iter()
            .chain(&services)
            .any(|p| exit(p).and_then(|e| e.code).is_none())
            || services.is_empty()
        {
            return (
                Uncertain,
                "加载器已创建游戏，结束时游戏仍在运行，服务或加载器的启动和退出记录尚不完整。"
                    .into(),
            );
        }
        return (
            Running,
            "游戏由加载器启动，抓拍结束时仍在运行。加载器与反作弊服务均以 0 退出。".into(),
        );
    }
    if let Some(loader) = loaders.first() {
        if let Some(end) = exit(loader) {
            return (
                Uncertain,
                format!(
                    "加载器已退出（{}），未记录到游戏启动。仅凭服务退出无法确定原因。",
                    code(end.code)
                ),
            );
        }
        return (
            Uncertain,
            "已记录加载器启动，未记录到加载器退出或游戏启动，请检查是否提前停止。".into(),
        );
    }
    if !services.is_empty() {
        return (
            Uncertain,
            "仅观察到反作弊服务启动，缺少本轮加载器和游戏启动记录。".into(),
        );
    }
    (
        Uncertain,
        "未记录到新的加载器或游戏启动，请在点击游玩之前开始抓拍。".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(t: &str, name: &str, pid: u32, parent: u32, code: Option<u32>) -> Event {
        Event {
            time: format!("2027-01-01T{t}+08:00"),
            created: pid.to_string(),
            name: name.into(),
            pid,
            start: code.is_none(),
            parent: code.is_none().then_some(parent),
            session: code.is_none().then_some(u32::from(name != SERVICE)),
            code,
        }
    }

    fn normal() -> Vec<Event> {
        vec![
            event("08:30:59.542", LOADER, 54228, 44460, None),
            event("08:31:01.717", SERVICE, 22436, 1944, None),
            event("08:31:03.872", SERVICE, 22436, 0, Some(0)),
            event("08:31:05.741", GAME, 43240, 54228, None),
            event("08:31:23.365", LOADER, 54228, 0, Some(0)),
        ]
    }

    fn process(name: &str, pid: u32) -> ProcInfo {
        ProcInfo {
            exe_file: name.into(),
            pid,
            parent: 0,
        }
    }

    #[test]
    fn service_exits_before_game_and_loader_exits_later() {
        let mut events = normal();
        events.reverse();
        let mut lines = vec![];
        let (status, _) = analyze(
            &mut events,
            &[
                process("GlyphClientApp.exe", 44460),
                process("services.exe", 1944),
            ],
            &[process(GAME, 43240)],
            &mut lines,
        )
        .unwrap();
        assert_eq!(status, CaptureStatus::Running);
        assert!(lines[0].contains("PPID=44460 (GlyphClientApp.exe)"));
        assert!(lines[2].contains("PPID=1944 (services.exe) Session=0 ExitCode=0x00000000"));
        assert!(lines[3].contains("+6199ms"));
        assert!(lines[3].contains("PPID=54228"));
        assert!(lines[4].contains("+23823ms"));
        assert!(lines[2].contains("存活 2155ms"));
    }

    #[test]
    fn no_game_is_not_proof_of_service_failure() {
        let mut events = normal();
        events.remove(3);
        assert_eq!(diagnose(&events, &[]).0, CaptureStatus::Uncertain);
        events[3].code = Some(5);
        let (status, msg) = diagnose(&events, &[]);
        assert_eq!(status, CaptureStatus::Abnormal);
        assert!(msg.contains("加载器") && msg.contains("0x00000005"));
        events[3].code = None;
        events[2].code = Some(0xe0191020);
        assert!(diagnose(&events, &[]).1.contains("0xE0191020"));
    }

    #[test]
    fn transient_game_and_pid_reuse() {
        let mut events = normal();
        events.insert(4, event("08:31:05.752", GAME, 43240, 0, Some(0xc0000005)));
        let (status, msg) = diagnose(&events, &[]);
        assert_eq!(status, CaptureStatus::Abnormal);
        assert!(msg.contains("0xC0000005"));
        events[4].created = "older".into();
        assert_eq!(diagnose(&events, &[]).0, CaptureStatus::Uncertain);
        assert_eq!(
            diagnose(&events, &[process(GAME, 43240)]).0,
            CaptureStatus::Running
        );
    }

    #[test]
    fn partial_or_unrelated_launch_never_confirms_success() {
        let mut events = normal();
        let live = [process(GAME, 43240)];
        for n in 0..events.len() {
            assert_eq!(diagnose(&events[..n], &live).0, CaptureStatus::Uncertain);
        }
        events[3].parent = Some(999);
        assert_eq!(diagnose(&events, &live).0, CaptureStatus::Uncertain);
        events.extend(normal());
        assert_eq!(diagnose(&events, &live).0, CaptureStatus::Uncertain);
    }

    #[test]
    #[ignore = "requires access to local System and Application logs"]
    fn windows_event_queries_are_valid() {
        assert!(query_xldr_7023_errors(10).is_some());
        assert!(query_app_crash_events(10).is_some());
    }

    #[test]
    #[ignore = "set TROVEPAL_TEST_ETL to a process ETL containing one whoami.exe invocation"]
    fn windows_etl_reader() {
        let source = std::env::var_os("TROVEPAL_TEST_ETL").unwrap();
        let path = std::env::temp_dir().join(format!("trove-test-{}.etl", rand::random::<u64>()));
        std::fs::copy(source, &path).unwrap();
        let result = read_trace(&path, &["whoami.exe"]);
        let _ = std::fs::remove_file(path.with_extension("json"));
        let _ = std::fs::remove_file(path);
        let trace = result.unwrap();
        assert_eq!(trace.events.len(), 2);
        assert!(trace.events[0].start && trace.events[0].parent.is_some());
        assert!(trace.events[0].same_process(&trace.events[1]));
        assert_eq!(trace.events[1].code, Some(0));
    }
}
