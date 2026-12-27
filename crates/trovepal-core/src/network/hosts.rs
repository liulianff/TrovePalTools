//! hosts 加速：把 Glyph/Trove 的登录、更新与 CDN 域名固定到自动探测出的
//! 最快 Akamai 边缘；带 UU 冲突防护、备份、提权 helper 与候选节点测速。
//!
//! 只动带标记的块，其余字节原样保留（含 S302 等第三方块）。
//! UU 会在驱动层虚拟化 hosts，读到的内容可能含 `#uu_acc`/`#uu_proxy`；
//! 此时拒绝写入，避免把 UU 注入内容烤进真实文件。

use std::collections::HashSet;
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::appdata;
use crate::native;

pub const BLOCK_BEGIN: &str = "# >>> TROVEPAL-TROVE-CDN BEGIN";
pub const BLOCK_END: &str = "# <<< TROVEPAL-TROVE-CDN END";

/// 网站验证码（Google reCAPTCHA）反代的 hosts 块：只把这几个域名指到本机。
pub const CAPTCHA_BEGIN: &str = "# >>> TROVEPAL-CAPTCHA BEGIN";
pub const CAPTCHA_END: &str = "# <<< TROVEPAL-CAPTCHA END";
pub const CAPTCHA_IP: &str = "127.0.0.1";
pub const CAPTCHA_DOMAINS: [&str; 4] = [
    "www.google.com",
    "www.recaptcha.net",
    "recaptcha.net",
    "recaptcha.google.com",
];

/// 被加速的域名；顺序固定，写进 hosts 块。
pub const DOMAINS: [&str; 6] = [
    "auth.trionworlds.com",
    "commerce.trionworlds.com",
    "store.trionworlds.com",
    "glyph.dyn.triongames.com",
    "trove-update.dyn.triongames.com",
    "client.downloader.gamigo.com",
];

const BUNDLE_HOST: &str = "trove-update.dyn.triongames.com";
const GLYPH_HOST: &str = "glyph.dyn.triongames.com";
const AUTH_HOST: &str = "auth.trionworlds.com";

/// 实测过的候选边缘（排除已知 0.2 MB/s 的节点）。
const SEED_IPS: [&str; 5] = [
    "23.220.68.31",
    "23.220.70.49",
    "23.193.186.20",
    "23.54.155.168",
    "203.80.97.53",
];

const UPDATE_BASE: &str = "http://trove-update.dyn.triongames.com/kiwi-live-client-patch//";
const AUTH_URL: &str = "https://auth.trionworlds.com/time";

/// UU 的 hosts 注入标记：任一出现即视为 UU 正在接管，拒绝写 hosts。
const UU_MARKERS: [&[u8]; 3] = [b"#uu_acc", b"#uu_proxy", b"127.100.163.1"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// hosts 里存在我们的块
    pub applied: bool,
    /// 块里解析到的 IP（空 = 未解析到）
    pub ip: String,
    /// UU/其他工具正在改写 hosts 视图
    pub uu_conflict: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub ip: String,
    /// MB/s（Tier 2 实测）
    pub mbps: f64,
    /// auth 域名的 TLS+首字节耗时（ms，探测失败为 0）
    pub auth_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostsError {
    /// UU 正在接管 hosts，拒绝写入
    UuConflict,
    InvalidIp(String),
    Io(String),
    /// 写入后回读不一致
    Verify(String),
}

impl HostsError {
    pub fn helper_exit_code(&self) -> i32 {
        match self {
            HostsError::InvalidIp(_) => 2,
            HostsError::UuConflict => 4,
            _ => 3,
        }
    }
}

impl std::fmt::Display for HostsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostsError::UuConflict => write!(
                f,
                "UU 正在接管这些域名（hosts 里出现 #uu_acc/#uu_proxy），请先退出 UU（含托盘）再应用/还原"
            ),
            HostsError::InvalidIp(ip) => write!(f, "无效的 IP: {ip}"),
            HostsError::Io(e) => write!(f, "hosts 读写失败: {e}"),
            HostsError::Verify(e) => write!(f, "hosts 写入校验失败: {e}"),
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn has_uu_markers(data: &[u8]) -> bool {
    UU_MARKERS.iter().any(|m| contains(data, m))
}

/// 找到 BEGIN..END 块的字节范围（含 END 行尾的换行）。
fn find_block_with(data: &[u8], begin_marker: &str, end_marker: &str) -> Option<(usize, usize)> {
    let begin = begin_marker.as_bytes();
    let end = end_marker.as_bytes();
    let mut i = 0usize;
    while i + begin.len() <= data.len() {
        // BOM 之后的第一个标记也视为行首（否则 BOM 会挡住块识别）
        let at_line_start =
            i == 0 || data[i - 1] == b'\n' || (i == 3 && data.starts_with(&[0xEF, 0xBB, 0xBF]));
        if at_line_start && &data[i..i + begin.len()] == begin {
            let mut j = i + begin.len();
            while j + end.len() <= data.len() {
                let end_line_start = j == 0 || data[j - 1] == b'\n';
                if end_line_start && &data[j..j + end.len()] == end {
                    let mut k = j + end.len();
                    while k < data.len() && data[k] != b'\n' {
                        k += 1;
                    }
                    if k < data.len() {
                        k += 1;
                    }
                    return Some((i, k));
                }
                j += 1;
            }
            return None; // 有 BEGIN 没 END：不改，交给人工检查
        }
        i += 1;
    }
    None
}

fn strip_block_with(mut data: Vec<u8>, begin: &str, end: &str) -> Vec<u8> {
    while let Some((b, e)) = find_block_with(&data, begin, end) {
        data.drain(b..e);
    }
    data
}

fn append_block_with(
    mut data: Vec<u8>,
    begin: &str,
    end: &str,
    ip: &str,
    domains: &[&str],
    note: &str,
) -> Vec<u8> {
    if !data.is_empty() && !data.ends_with(b"\n") {
        data.extend_from_slice(b"\r\n");
    }
    let mut block = String::new();
    block.push_str(begin);
    block.push_str(" (auto by TrovePal Tools)\r\n");
    block.push_str(note);
    block.push_str("\r\n");
    for domain in domains {
        block.push_str(ip);
        block.push(' ');
        block.push_str(domain);
        block.push_str("\r\n");
    }
    block.push_str(end);
    block.push_str("\r\n");
    data.extend_from_slice(block.as_bytes());
    data
}

/// 把块放到文件最前面：Windows 按出现顺序取 hosts 记录，先出现的优先。
/// 验证码映射必须抢在其它 google.com 记录之前，否则 hosts 里已有的条目会赢。
fn prepend_block_with(
    data: Vec<u8>,
    begin: &str,
    end: &str,
    ip: &str,
    domains: &[&str],
    note: &str,
) -> Vec<u8> {
    let mut block = String::new();
    block.push_str(begin);
    block.push_str(" (auto by TrovePal Tools)\r\n");
    block.push_str(note);
    block.push_str("\r\n");
    for domain in domains {
        block.push_str(ip);
        block.push(' ');
        block.push_str(domain);
        block.push_str("\r\n");
    }
    block.push_str(end);
    block.push_str("\r\n");
    let block = block.into_bytes();
    // 保留原文件可能的 UTF-8 BOM，块插在 BOM 之后（否则第一行会被 BOM 污染）
    let mut out = Vec::with_capacity(block.len() + data.len());
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        out.extend_from_slice(&data[..3]);
        out.extend_from_slice(&block);
        out.extend_from_slice(&data[3..]);
    } else {
        out.extend_from_slice(&block);
        out.extend_from_slice(&data);
    }
    out
}

fn find_block(data: &[u8]) -> Option<(usize, usize)> {
    find_block_with(data, BLOCK_BEGIN, BLOCK_END)
}

fn strip_block(data: Vec<u8>) -> Vec<u8> {
    strip_block_with(data, BLOCK_BEGIN, BLOCK_END)
}

fn append_block(data: Vec<u8>, ip: &str) -> Vec<u8> {
    append_block_with(
        data,
        BLOCK_BEGIN,
        BLOCK_END,
        ip,
        &DOMAINS,
        "# edge auto-detected on launch; re-detected automatically",
    )
}

/// 纯字节合并：去旧块、追加新块；其余内容与换行保持原样。幂等。
pub fn merge_block(input: &[u8], ip: &str) -> Vec<u8> {
    append_block(strip_block(input.to_vec()), ip)
}

/// 纯字节移除：只删标记块。
pub fn remove_block(input: &[u8]) -> Vec<u8> {
    strip_block(input.to_vec())
}

/// 块内第一个 IPv4（跳过注释/空行）。
fn block_ip(block: &[u8]) -> String {
    for line in block.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let text = String::from_utf8_lossy(line);
        let text = text.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        if let Some(first) = text.split_whitespace().next() {
            if first.parse::<Ipv4Addr>().is_ok() {
                return first.to_string();
            }
        }
    }
    String::new()
}

/// 纯字节扫描：块是否存在、块内 IP、是否被 UU 接管。
pub fn scan(input: &[u8]) -> Status {
    let uu_conflict = has_uu_markers(input);
    let Some((b, e)) = find_block(input) else {
        return Status {
            applied: false,
            ip: String::new(),
            uu_conflict,
        };
    };
    Status {
        applied: true,
        ip: block_ip(&input[b..e]),
        uu_conflict,
    }
}

// ---------------------------------------------------------------- 网站验证码块

fn find_captcha_block(data: &[u8]) -> Option<(usize, usize)> {
    find_block_with(data, CAPTCHA_BEGIN, CAPTCHA_END)
}

/// 纯字节合并验证码块：保留其他块，幂等；放在文件最前保证优先。
pub fn captcha_merge_block(input: &[u8]) -> Vec<u8> {
    prepend_block_with(
        strip_block_with(input.to_vec(), CAPTCHA_BEGIN, CAPTCHA_END),
        CAPTCHA_BEGIN,
        CAPTCHA_END,
        CAPTCHA_IP,
        &CAPTCHA_DOMAINS,
        "# Google reCAPTCHA -> local reverse proxy; removed when disabled",
    )
}

/// 纯字节移除验证码块，其他内容原样保留。
pub fn captcha_remove_block(input: &[u8]) -> Vec<u8> {
    strip_block_with(input.to_vec(), CAPTCHA_BEGIN, CAPTCHA_END)
}

/// 验证码块内的 IP（None = 没有块）。
pub fn captcha_scan(input: &[u8]) -> Option<String> {
    find_captcha_block(input).map(|(b, e)| block_ip(&input[b..e]))
}

/// 只读：hosts 里是否还有验证码块（残留检测用）。
pub fn captcha_status() -> Option<String> {
    read_hosts().ok().and_then(|d| captcha_scan(&d))
}

/// helper（管理员）写验证码块 + flush DNS + 回读校验。
pub fn captcha_apply() -> Result<(), HostsError> {
    let data = read_hosts()?;
    if find_captcha_block(&data).is_none() && contains(&data, CAPTCHA_BEGIN.as_bytes()) {
        return Err(HostsError::Verify(
            "hosts 里的验证码标记块不完整（缺少 END），请先手动清理".to_string(),
        ));
    }
    backup_hosts(&data)?;
    let merged = captcha_merge_block(&data);
    write_hosts(&merged)?;
    flush_dns();
    let check = captcha_scan(&read_hosts()?);
    if check.as_deref() != Some(CAPTCHA_IP) {
        return Err(HostsError::Verify(format!(
            "验证码块回读异常（{:?}）",
            check
        )));
    }
    Ok(())
}

/// helper（管理员）移除验证码块 + flush DNS。
pub fn captcha_remove() -> Result<(), HostsError> {
    let data = read_hosts()?;
    if find_captcha_block(&data).is_none() {
        if contains(&data, CAPTCHA_BEGIN.as_bytes()) {
            return Err(HostsError::Verify(
                "hosts 里的验证码标记块不完整（缺少 END），请先手动清理".to_string(),
            ));
        }
        return Ok(());
    }
    backup_hosts(&data)?;
    write_hosts(&captcha_remove_block(&data))?;
    flush_dns();
    Ok(())
}

pub fn hosts_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32")
        .join("drivers")
        .join("etc")
        .join("hosts")
}

fn read_hosts() -> Result<Vec<u8>, HostsError> {
    fs::read(hosts_path()).map_err(|e| HostsError::Io(e.to_string()))
}

/// 只读状态（不解析 DNS，UI 可随时调用）。
pub fn read_status() -> Status {
    match read_hosts() {
        Ok(data) => scan(&data),
        Err(_) => Status::default(),
    }
}

fn backup_hosts(data: &[u8]) -> Result<PathBuf, HostsError> {
    let dir = appdata::ensure().map_err(|e| {
        crate::diag::error(
            "hosts",
            format!(
                "准备 hosts 备份目录失败 hosts={} error={e}",
                hosts_path().display()
            ),
        );
        HostsError::Io(e.to_string())
    })?;
    let dir = dir.join("hosts-backups");
    fs::create_dir_all(&dir).map_err(|e| {
        crate::diag::error(
            "hosts",
            format!("创建 hosts 备份目录失败 path={} error={e}", dir.display()),
        );
        HostsError::Io(e.to_string())
    })?;
    let name = format!("hosts-{}.txt", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let path = dir.join(name);
    fs::write(&path, data).map_err(|e| {
        crate::diag::error(
            "hosts",
            format!(
                "写入 hosts 备份失败 hosts={} backup={} error={e}",
                hosts_path().display(),
                path.display()
            ),
        );
        HostsError::Io(e.to_string())
    })?;
    prune_backups(&dir);
    Ok(path)
}

fn prune_backups(dir: &Path) {
    let mut files: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|e| e == "txt").unwrap_or(false))
            .collect(),
        Err(_) => return,
    };
    files.sort();
    while files.len() > 5 {
        let old = files.remove(0);
        let _ = fs::remove_file(old);
    }
}

#[cfg(windows)]
fn flush_dns() {
    use std::os::windows::process::CommandExt;
    let _ = Command::new("ipconfig")
        .arg("/flushdns")
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .status();
}

#[cfg(not(windows))]
fn flush_dns() {}

fn write_hosts(data: &[u8]) -> Result<(), HostsError> {
    fs::write(hosts_path(), data).map_err(|e| {
        crate::diag::error(
            "hosts",
            format!(
                "写入 hosts 失败 path={} permission_denied={} error={e}",
                hosts_path().display(),
                e.kind() == io::ErrorKind::PermissionDenied
            ),
        );
        if e.kind() == io::ErrorKind::PermissionDenied {
            HostsError::Io("拒绝访问：需要管理员权限".to_string())
        } else {
            HostsError::Io(e.to_string())
        }
    })
}

/// 应用 hosts（需要管理员；非提权请用 `apply_elevated`）。
pub fn apply(ip: &str) -> Result<Status, HostsError> {
    let ip: Ipv4Addr = ip
        .trim()
        .parse()
        .map_err(|_| HostsError::InvalidIp(ip.to_string()))?;
    let ip = ip.to_string();
    let data = read_hosts()?;
    if has_uu_markers(&data) {
        return Err(HostsError::UuConflict);
    }
    if find_block(&data).is_none() && contains(&data, BLOCK_BEGIN.as_bytes()) {
        return Err(HostsError::Verify(
            "hosts 里的标记块不完整（缺少 END），请先手动清理".to_string(),
        ));
    }
    backup_hosts(&data)?;
    let merged = merge_block(&data, &ip);
    write_hosts(&merged)?;
    flush_dns();
    let check = scan(&read_hosts()?);
    if !check.applied || check.ip != ip {
        crate::diag::error(
            "hosts",
            format!(
                "hosts 写入回读失败 path={} target_ip={} applied={} actual_ip={}",
                hosts_path().display(),
                ip,
                check.applied,
                check.ip
            ),
        );
        return Err(HostsError::Verify(format!(
            "回读块状态异常（applied={}, ip={}）",
            check.applied, check.ip
        )));
    }
    Ok(check)
}

/// 移除我们的块（需要管理员；非提权请用 `remove_elevated`）。
pub fn remove() -> Result<Status, HostsError> {
    let data = read_hosts()?;
    if has_uu_markers(&data) {
        return Err(HostsError::UuConflict);
    }
    if find_block(&data).is_none() && contains(&data, BLOCK_BEGIN.as_bytes()) {
        return Err(HostsError::Verify(
            "hosts 里的标记块不完整（缺少 END），请先手动清理".to_string(),
        ));
    }
    if find_block(&data).is_none() {
        return Ok(scan(&data));
    }
    backup_hosts(&data)?;
    let stripped = remove_block(&data);
    write_hosts(&stripped)?;
    flush_dns();
    Ok(scan(&read_hosts()?))
}

fn run_elevated_helper(exe: &Path, params: &str) -> Result<Status, HostsError> {
    let code = native::runas_wait(exe, params).map_err(|e| {
        crate::diag::warn(
            "hosts",
            format!(
                "hosts UAC helper 失败 exe={} hosts={} params={} error={e:?}",
                exe.display(),
                hosts_path().display(),
                params
            ),
        );
        match e {
            native::RunAsError::Cancelled => HostsError::Io("已取消管理员授权".to_string()),
            native::RunAsError::Failed(msg) => HostsError::Io(msg),
        }
    })?;
    if code == 0 {
        return Ok(read_status());
    }
    crate::diag::error(
        "hosts",
        format!(
            "hosts 提权 helper 失败 exe={} hosts={} params={} exit_code={code}",
            exe.display(),
            hosts_path().display(),
            params
        ),
    );
    Err(match code {
        4 => HostsError::UuConflict,
        2 => HostsError::InvalidIp(String::new()),
        other => HostsError::Io(format!("提权 helper 退出码 {other}")),
    })
}

/// 需要时通过 UAC 拉起自身 helper 写 hosts。
pub fn apply_elevated(ip: &str) -> Result<Status, HostsError> {
    if native::is_elevated() {
        return apply(ip);
    }
    let exe = std::env::current_exe().map_err(|e| HostsError::Io(e.to_string()))?;
    run_elevated_helper(&exe, &format!("--hosts-apply {ip}"))
}

/// 已应用且 IP 相同就直接返回，避免每次启动/应用都弹 UAC。
pub fn ensure_applied(ip: &str) -> Result<Status, HostsError> {
    let status = read_status();
    if status.uu_conflict {
        return Err(HostsError::UuConflict);
    }
    if status.applied && status.ip == ip.trim() {
        return Ok(status);
    }
    apply_elevated(ip)
}

/// 需要时通过 UAC 拉起自身 helper 移除块。
pub fn remove_elevated() -> Result<Status, HostsError> {
    if native::is_elevated() {
        return remove();
    }
    let exe = std::env::current_exe().map_err(|e| HostsError::Io(e.to_string()))?;
    run_elevated_helper(&exe, "--hosts-remove")
}

// ---------------------------------------------------------------- helper 模式

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperAction {
    Apply(String),
    Remove,
}

/// 纯函数：从 argv 识别 `--hosts-apply <ip>` / `--hosts-remove`。
pub fn helper_args_from(args: &[String]) -> Option<HelperAction> {
    if let Some(pos) = args.iter().position(|a| a == "--hosts-apply") {
        let ip = args.get(pos + 1)?.trim().to_string();
        if ip.parse::<Ipv4Addr>().is_err() {
            return None;
        }
        return Some(HelperAction::Apply(ip));
    }
    if args.iter().any(|a| a == "--hosts-remove") {
        return Some(HelperAction::Remove);
    }
    None
}

pub fn parse_helper_args() -> Option<HelperAction> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    helper_args_from(&args)
}

/// helper 入口：执行后退出（不进入 GUI/单实例）。
pub fn run_helper(action: HelperAction) -> ! {
    let code = match action {
        HelperAction::Apply(ip) => match apply(&ip) {
            Ok(_) => 0,
            Err(e) => {
                crate::diag::error(
                    "hosts",
                    format!(
                        "helper apply failed hosts={} target_ip={} error={e}",
                        hosts_path().display(),
                        ip
                    ),
                );
                e.helper_exit_code()
            }
        },
        HelperAction::Remove => match remove() {
            Ok(_) => 0,
            Err(e) => {
                crate::diag::error(
                    "hosts",
                    format!(
                        "helper remove failed hosts={} error={e}",
                        hosts_path().display()
                    ),
                );
                e.helper_exit_code()
            }
        },
    };
    std::process::exit(code);
}

// ---------------------------------------------------------------- 自动测速

fn remote_version() -> Option<String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let url = format!("{UPDATE_BASE}public/kiwi-live-us.txt");
    let text = client.get(url).send().ok()?.text().ok()?;
    text.split('|')
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn local_version(game_dir: &str) -> Option<String> {
    let manifest = Path::new(game_dir).join("manifest.txt");
    let text = fs::read_to_string(manifest).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("version ").map(|v| v.trim().to_string()))
        .filter(|s| !s.is_empty())
}

/// 待测 URL：优先当前待更新 bundle，其次 recovery 大文件。
fn probe_urls(game_dir: &str) -> Vec<String> {
    let mut urls = Vec::with_capacity(2);
    if let (Some(local), Some(remote)) = (local_version(game_dir), remote_version()) {
        if local != remote {
            urls.push(format!(
                "{UPDATE_BASE}content/pc-live/bundle_{local}-{remote}.0"
            ));
        }
    }
    urls.push(format!(
        "{UPDATE_BASE}content/patchkiwi-live-us04/recovery/audio/archive4.tfa"
    ));
    urls
}

fn doh_v4(domain: &str) -> Vec<Ipv4Addr> {
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let url = format!("https://dns.alidns.com/resolve?name={domain}&type=A");
    let json: Value = match client
        .get(url)
        .header("accept", "application/dns-json")
        .send()
        .and_then(|r| r.json())
    {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    json.get("Answer")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("data")?.as_str()?.parse::<Ipv4Addr>().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn candidates(prefer: Option<&str>) -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = Vec::new();
    if let Some(p) = prefer.and_then(|s| s.trim().parse::<Ipv4Addr>().ok()) {
        ips.push(p);
    }
    ips.extend(SEED_IPS.iter().filter_map(|s| s.parse::<Ipv4Addr>().ok()));
    for domain in [BUNDLE_HOST, GLYPH_HOST, AUTH_HOST] {
        if let Ok(addrs) = (domain, 80).to_socket_addrs() {
            for addr in addrs {
                if let IpAddr::V4(v4) = addr.ip() {
                    ips.push(v4);
                }
            }
        }
    }
    for domain in [BUNDLE_HOST, GLYPH_HOST] {
        ips.extend(doh_v4(domain));
    }
    let mut seen = HashSet::new();
    ips.retain(|ip| seen.insert(*ip));
    ips.truncate(10);
    ips
}

fn probe(url: &str, ip: Ipv4Addr, start: u64, end: u64, timeout: Duration) -> Option<f64> {
    let addr = SocketAddr::from((ip, 80));
    let client = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .resolve(BUNDLE_HOST, addr)
        .build()
        .ok()?;
    let started = Instant::now();
    let resp = client
        .get(url)
        .header("range", format!("bytes={start}-{end}"))
        .send()
        .ok()?;
    if resp.status().as_u16() != 206 {
        return None;
    }
    let bytes = resp.bytes().ok()?;
    if bytes.len() < 32 * 1024 {
        return None;
    }
    let secs = started.elapsed().as_secs_f64().max(0.001);
    Some((bytes.len() as f64 / 1_000_000.0) / secs)
}

fn auth_ttfb_ms(ip: Ipv4Addr) -> Option<u64> {
    let addr = SocketAddr::from((ip, 443));
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .resolve(AUTH_HOST, addr)
        .build()
        .ok()?;
    let started = Instant::now();
    let resp = client.get(AUTH_URL).send().ok()?;
    if resp.status().is_success() {
        Some(started.elapsed().as_millis() as u64)
    } else {
        None
    }
}

/// 自动探测当前最快边缘：Tier1 64KB 并行筛选，Tier2 2MB 复核，
/// 再对胜者做一次 auth 首字节检查（>1.5s 退到第二名）。
/// `prefer` 是当前已应用的 IP：若它仍有最优节点 70% 的吞吐就保持不变，
/// 避免每次启动都因为微小波动重写 hosts / 反复弹 UAC。
pub fn detect_best_ip(game_dir: &str, prefer: Option<&str>) -> Result<Detection, String> {
    let ips = candidates(prefer);
    if ips.is_empty() {
        return Err("没有可用的候选节点".to_string());
    }
    let urls = probe_urls(game_dir);
    if urls.is_empty() {
        return Err("没有可用的测速地址".to_string());
    }

    let mut handles = Vec::new();
    for ip in ips {
        let urls = urls.clone();
        handles.push(thread::spawn(move || {
            for url in urls {
                if let Some(mbps) = probe(&url, ip, 0, 65_535, Duration::from_secs(5)) {
                    return Some((ip, mbps));
                }
            }
            None
        }));
    }
    let mut tier1: Vec<(Ipv4Addr, f64)> = handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect();
    if tier1.is_empty() {
        return Err("所有候选节点测速都失败".to_string());
    }
    tier1.sort_by(|a, b| b.1.total_cmp(&a.1));
    tier1.truncate(3);

    let urls2 = urls.clone();
    let mut tier2: Vec<(Ipv4Addr, f64)> = Vec::new();
    for (ip, fallback) in &tier1 {
        let mut best = *fallback;
        for url in &urls2 {
            if let Some(mbps) = probe(url, *ip, 0, 2_097_151, Duration::from_secs(10)) {
                best = best.max(mbps);
                break;
            }
        }
        tier2.push((*ip, best));
    }
    tier2.sort_by(|a, b| b.1.total_cmp(&a.1));
    if tier2.is_empty() {
        return Err("所有候选节点复核都失败".to_string());
    }

    let mut chosen = tier2[0];
    if let Some(p) = prefer.and_then(|s| s.trim().parse::<Ipv4Addr>().ok()) {
        if let Some((_, mbps)) = tier2.iter().find(|(ip, _)| *ip == p) {
            if *mbps >= tier2[0].1 * 0.7 {
                chosen = (p, *mbps);
            }
        }
    }
    let mut auth_ms = auth_ttfb_ms(chosen.0).unwrap_or(0);
    if auth_ms > 1500 && chosen.0 != tier2[0].0 {
        chosen = tier2[0];
        auth_ms = auth_ttfb_ms(chosen.0).unwrap_or(0);
    }

    Ok(Detection {
        ip: chosen.0.to_string(),
        mbps: chosen.1,
        auth_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "127.0.0.1 localhost\r\n# S302 END\r\n";

    #[test]
    fn merge_appends_and_preserves_original() {
        let out = merge_block(SAMPLE.as_bytes(), "23.220.68.31");
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with(SAMPLE));
        assert!(text.contains(BLOCK_BEGIN));
        assert!(text.contains("23.220.68.31 auth.trionworlds.com"));
        assert_eq!(scan(&out).ip, "23.220.68.31");
        assert!(scan(&out).applied);
        assert!(!scan(&out).uu_conflict);
    }

    #[test]
    fn merge_is_idempotent() {
        let once = merge_block(SAMPLE.as_bytes(), "23.220.68.31");
        let twice = merge_block(&once, "23.220.68.31");
        assert_eq!(once, twice);
    }

    #[test]
    fn merge_replaces_old_ip() {
        let once = merge_block(SAMPLE.as_bytes(), "23.220.68.31");
        let twice = merge_block(&once, "23.220.70.49");
        assert_eq!(scan(&twice).ip, "23.220.70.49");
        let text = String::from_utf8_lossy(&twice);
        assert_eq!(text.matches(BLOCK_BEGIN).count(), 1);
        assert!(!text.contains("23.220.68.31"));
    }

    #[test]
    fn remove_only_removes_our_block() {
        let merged = merge_block(SAMPLE.as_bytes(), "23.220.68.31");
        let removed = remove_block(&merged);
        assert_eq!(removed, SAMPLE.as_bytes());
        assert!(!scan(&removed).applied);
    }

    #[test]
    fn remove_without_block_is_noop() {
        assert_eq!(remove_block(SAMPLE.as_bytes()), SAMPLE.as_bytes());
    }

    #[test]
    fn scan_detects_uu_markers() {
        let mut data = SAMPLE.as_bytes().to_vec();
        data.extend_from_slice(b"#uu_acc23.220.68.31 auth.trionworlds.com\r\n");
        assert!(scan(&data).uu_conflict);
        let data2 = b"127.100.163.1 steamcommunity.com #uu_proxy\r\n".to_vec();
        assert!(scan(&data2).uu_conflict);
    }

    #[test]
    fn merge_handles_missing_trailing_newline() {
        let out = merge_block(b"127.0.0.1 localhost", "1.2.3.4");
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("127.0.0.1 localhost\r\n"));
    }

    #[test]
    fn captcha_block_coexists_with_cdn_block() {
        let cdn = merge_block(SAMPLE.as_bytes(), "23.220.68.31");
        let both = captcha_merge_block(&cdn);
        let text = String::from_utf8_lossy(&both);
        assert_eq!(text.matches(BLOCK_BEGIN).count(), 1);
        assert_eq!(text.matches(CAPTCHA_BEGIN).count(), 1);
        assert_eq!(captcha_scan(&both).as_deref(), Some(CAPTCHA_IP));
        assert_eq!(scan(&both).ip, "23.220.68.31");

        // 删验证码块不影响 CDN 块
        let only_cdn = captcha_remove_block(&both);
        assert_eq!(only_cdn, cdn);
        assert!(captcha_scan(&only_cdn).is_none());
        assert!(scan(&only_cdn).applied);

        // 删 CDN 块不影响验证码块
        let only_captcha = remove_block(&both);
        assert!(captcha_scan(&only_captcha).is_some());
        assert!(!scan(&only_captcha).applied);
    }

    #[test]
    fn captcha_block_is_first_and_idempotent() {
        let cdn = merge_block(SAMPLE.as_bytes(), "23.220.68.31");
        let both = captcha_merge_block(&cdn);
        let text = String::from_utf8_lossy(&both);
        assert!(text.starts_with(CAPTCHA_BEGIN));
        assert!(text.find(CAPTCHA_BEGIN) < text.find(BLOCK_BEGIN));
        // 移除后必须逐字节回到合并前
        assert_eq!(captcha_remove_block(&both), cdn);
    }

    #[test]
    fn captcha_block_keeps_bom_and_precedes_existing_entries() {
        let data = b"\xEF\xBB\xBF127.0.0.1 localhost\r\n0.0.0.0 www.google.com\r\n";
        let out = captcha_merge_block(data);
        assert!(out.starts_with(b"\xEF\xBB\xBF"));
        let text = String::from_utf8_lossy(&out);
        let cap = text.find(CAPTCHA_BEGIN).expect("captcha block");
        let old = text.find("0.0.0.0 www.google.com").expect("old entry");
        assert!(cap < old, "captcha block must come first");
        assert_eq!(captcha_remove_block(&out), data);
    }

    #[test]
    fn captcha_merge_is_idempotent_and_replaces_old() {
        let once = captcha_merge_block(SAMPLE.as_bytes());
        let twice = captcha_merge_block(&once);
        assert_eq!(once, twice);
        let text = String::from_utf8_lossy(&twice);
        assert_eq!(text.matches(CAPTCHA_BEGIN).count(), 1);
    }

    #[test]
    fn captcha_block_written_with_domains() {
        let out = captcha_merge_block(SAMPLE.as_bytes());
        let text = String::from_utf8_lossy(&out);
        for d in CAPTCHA_DOMAINS {
            assert!(text.contains(&format!("127.0.0.1 {d}")), "missing {d}");
        }
        assert!(!text.contains("www.gstatic.com"));
    }

    #[test]
    fn helper_args_parse() {
        let a = vec!["--hosts-apply".to_string(), "1.2.3.4".to_string()];
        assert_eq!(
            helper_args_from(&a),
            Some(HelperAction::Apply("1.2.3.4".to_string()))
        );
        let b = vec!["--hosts-remove".to_string()];
        assert_eq!(helper_args_from(&b), Some(HelperAction::Remove));
        let c = vec!["--hosts-apply".to_string(), "bad".to_string()];
        assert_eq!(helper_args_from(&c), None);
        assert_eq!(helper_args_from(&[]), None);
    }

    /// 真机联网测速（默认忽略）：验证候选发现、Range 探测与 auth 检查。
    #[test]
    #[ignore = "需要真实网络与本机游戏目录"]
    fn live_detect_picks_edge() {
        let d = detect_best_ip(r"D:\Game\Glyph\Games\Trove\Live", None).expect("detect_best_ip");
        println!("detected: {d:?}");
        assert!(!d.ip.is_empty());
        assert!(d.mbps > 0.0);
    }

    /// 当前节点仍然够快时应保持不换（避免每次启动 UAC）。
    #[test]
    #[ignore = "需要真实网络与本机游戏目录"]
    fn live_prefer_keeps_current() {
        let d = detect_best_ip(r"D:\Game\Glyph\Games\Trove\Live", Some("203.80.97.53"))
            .expect("detect_best_ip");
        println!("with prefer: {d:?}");
        assert_eq!(d.ip, "203.80.97.53");
    }
}
