//! 网站 Google reCAPTCHA 加速：本地 CA + `127.0.0.1:443` HTTPS 反代。
//!
//! 背景：`trovesaurus.com` / Glyph 账号页硬编码 `https://www.google.com/recaptcha/api.js`，
//! 国内直连超时；hosts 指到国内 Google 边缘会 404。
//! 本地根证书 + 本地 TLS 终止 + 把 `/recaptcha/*` 用 SNI/Host=`www.recaptcha.net`
//! 转发到国内 Google 节点。
//!
//! 安全边界（重要）：
//! - 持久 CA 证书安装到本机 `LocalMachine\Root`，通过 `NameConstraints` 严格限定
//!   仅允许 4 个 reCAPTCHA 域名；CA 私钥签发叶子后即丢弃，不落盘。
//! - 证书与叶子私钥存放在 `ProgramData\TrovePalTools\captcha-ca`，经 `icacls`
//!   仅授权 `SYSTEM` 与 `Administrators` 访问，并拒绝链接/重解析点。
//! - 监听只绑 `127.0.0.1:443`，Host 白名单固定 4 个域名，路径只放行 `/recaptcha`；
//!   其余路径返回 404 占位，不做通用代理。
//! - 诊断模式（`--no-cert`）使用内存一次性证书，不落盘、不装根证书。
//!
//! 生命周期：App 以 UAC 拉起 `--captcha-proxy --parent-pid N`，helper 独占
//! 443、写 hosts 块、复用/安装持久 CA、服务；父进程退出或 stop 文件出现 →
//! 关监听、删 hosts 块（根证书保留供下次复用，可手动卸载/重置）。

use std::fs;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::header::{HeaderName, HeaderValue};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use crate::appdata;
use crate::diag;
use crate::hosts;
use crate::native;
use crate::util;

pub const HELPER_FLAG: &str = "--captcha-proxy";
pub const CLEANUP_FLAG: &str = "--captcha-cleanup";
pub const UNINSTALL_CERT_FLAG: &str = "--captcha-uninstall-cert";
pub const RESET_CERT_FLAG: &str = "--captcha-reset-cert";
pub const CA_CN: &str = "TrovePal Captcha CA";
/// CA/叶子证书到期日（与 generate_material 里的 date_time_ymd 保持一致）。
pub const CA_NOT_AFTER: &str = "2036-01-01";

/// 持久 CA/叶子证书目录（ProgramData，管理员独占）。
const CA_DIR_PARENT: &str = "TrovePalTools";
const CA_DIR_NAME: &str = "captcha-ca";
const CA_CERT_FILE: &str = "ca.der";
const LEAF_CERT_FILE: &str = "leaf.der";
const LEAF_KEY_FILE: &str = "leaf-key.der";

const LISTEN: &str = "127.0.0.1:443";
const UPSTREAM_HOST: &str = "www.recaptcha.net";
const STATUS_FILE: &str = "captcha-proxy.status";
const STOP_FILE: &str = "captcha-proxy.stop";
/// ready 心跳超过这个秒数即视为 helper 已死（helper 每 2s 刷新）。
const HEARTBEAT_STALE_SECS: i64 = 8;
/// starting 阶段要探测上游（最多 ~9s）+ 装证书，心跳不会每 2s 刷新。
const STARTING_STALE_SECS: i64 = 45;
const MAX_REQUEST_HEAD: usize = 64 * 1024;
const MAX_REQUEST_BODY: usize = 4 * 1024 * 1024;

/// 根证书/叶子证书覆盖的域名（与 hosts 块、Host 白名单保持一致）。
const SANS: [&str; 4] = [
    "www.google.com",
    "www.recaptcha.net",
    "recaptcha.net",
    "recaptcha.google.com",
];

/// S302 实测可用的国内 Google 边缘（recaptcha.net vhost）。
const UPSTREAM_IPS: [&str; 16] = [
    "114.250.63.34",
    "114.250.64.34",
    "114.250.65.34",
    "114.250.66.34",
    "114.250.67.34",
    "114.250.68.34",
    "114.250.69.34",
    "114.250.70.34",
    "220.181.174.34",
    "220.181.174.98",
    "220.181.174.162",
    "220.181.174.226",
    "203.208.40.2",
    "203.208.40.66",
    "203.208.43.98",
    "120.253.255.162",
];

// ---------------------------------------------------------------- 状态文件

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// stopped / starting / ready / error
    pub state: String,
    /// 错误说明（error 时）
    pub detail: String,
    /// 选中的上游 IP
    pub upstream: String,
    pub pid: u32,
    /// 最后心跳（Unix 秒）
    pub tick: i64,
}

impl Status {
    pub fn fresh(&self) -> bool {
        self.tick > 0 && util::now_unix().saturating_sub(self.tick) <= HEARTBEAT_STALE_SECS
    }

    /// helper 正在服务（ready 且心跳新鲜）
    pub fn active(&self) -> bool {
        self.state == "ready" && self.fresh()
    }

    /// starting 且未超时（探测/装证书阶段没有心跳）
    pub fn starting_fresh(&self) -> bool {
        self.tick > 0 && util::now_unix().saturating_sub(self.tick) <= STARTING_STALE_SECS
    }
}

/// helper 由 App 通过 `--state-dir` 指定状态/控制文件目录。
/// 这样即使 UAC 用了另一个管理员账号，状态文件仍落在原用户的 LocalAppData。
static STATE_DIR: OnceLock<PathBuf> = OnceLock::new();
/// 加速启动时由 App 传入的 CDN hosts IP；helper 写 CDN 块后启动代理（一次 UAC 完成两件事）。
static CDN_IP: OnceLock<String> = OnceLock::new();

fn state_dir() -> PathBuf {
    STATE_DIR.get().cloned().unwrap_or_else(appdata::dir)
}

pub fn status_path() -> PathBuf {
    state_dir().join(STATUS_FILE)
}

pub fn stop_path() -> PathBuf {
    state_dir().join(STOP_FILE)
}

/// helper 运行期间临时落盘的 CA 公钥（App 用于兜底安装到当前用户 Root）。
pub fn ca_pem_path() -> PathBuf {
    state_dir().join("captcha-ca.pem")
}

fn parse_status(text: &str) -> Status {
    let mut st = Status::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "state" => st.state = v.trim().to_string(),
            "detail" => st.detail = v.trim().to_string(),
            "upstream" => st.upstream = v.trim().to_string(),
            "pid" => st.pid = v.trim().parse().unwrap_or(0),
            "tick" => st.tick = v.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    st
}

pub fn read_status() -> Status {
    fs::read_to_string(status_path())
        .map(|t| parse_status(&t))
        .unwrap_or_default()
}

fn write_status(state: &str, detail: &str, upstream: &str) {
    let dir = state_dir();
    let _ = fs::create_dir_all(&dir);
    let clean = |s: &str| s.replace(['\r', '\n'], " ");
    let text = format!(
        "state={}\ndetail={}\nupstream={}\npid={}\ntick={}\n",
        clean(state),
        clean(detail),
        clean(upstream),
        std::process::id(),
        util::now_unix()
    );
    let tmp = dir.join(format!("{STATUS_FILE}.tmp"));
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, dir.join(STATUS_FILE));
    }
}

fn remove_status() {
    let _ = fs::remove_file(status_path());
}

// ---------------------------------------------------------------- App 侧控制

/// 以 UAC 拉起常驻 helper（不等待）。
pub fn start() -> Result<(), String> {
    start_with_cdn(None)
}

/// 加速启动：一次 UAC 内让 helper 先写 CDN hosts，再启动验证码代理。
pub fn start_with_cdn(cdn_ip: Option<&str>) -> Result<(), String> {
    let st = read_status();
    if st.active() || (st.state == "starting" && st.starting_fresh()) {
        return Ok(());
    }
    let _ = fs::remove_file(stop_path());
    // 清掉上次崩溃留下的 ready/error：避免 UAC 等待期间被误判为“已退出”
    remove_status();
    let exe = std::env::current_exe().map_err(|e| format!("取当前程序路径失败: {e}"))?;
    let cdn = cdn_ip
        .map(str::trim)
        .filter(|s| s.parse::<Ipv4Addr>().is_ok())
        .map(|s| format!(" --cdn-ip {s}"))
        .unwrap_or_default();
    let params = format!(
        "{HELPER_FLAG} --parent-pid {} --state-dir \"{}\"{}",
        std::process::id(),
        state_dir().display(),
        cdn
    );
    native::runas_spawn(&exe, &params).map_err(|e| match e {
        native::RunAsError::Cancelled => "已取消管理员授权".to_string(),
        native::RunAsError::Failed(msg) => msg,
    })?;
    Ok(())
}

/// 让 helper 清理并退出（不等待；helper 也会在父进程退出时自动清理）。
pub fn request_stop() {
    let dir = state_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(dir.join(STOP_FILE), b"stop");
}

/// 清理残留的 hosts 块（需要管理员；走短命 helper）。根证书是持久安装，不在这里删。
pub fn cleanup_elevated() -> Result<(), String> {
    if native::is_elevated() || (hosts::captcha_status().is_none() && !hosts::read_status().applied)
    {
        return cleanup_direct();
    }
    let exe = std::env::current_exe().map_err(|e| format!("取当前程序路径失败: {e}"))?;
    let params = format!("{CLEANUP_FLAG} --state-dir \"{}\"", state_dir().display());
    match native::runas_wait(&exe, &params) {
        Ok(0) => Ok(()),
        Ok(2) => Err("验证码加速正在运行，请先关闭开关".to_string()),
        Ok(code) => Err(format!("清理 helper 退出码 {code}")),
        Err(native::RunAsError::Cancelled) => Err("已取消管理员授权".to_string()),
        Err(native::RunAsError::Failed(msg)) => Err(msg),
    }
}

fn cleanup_direct() -> Result<(), String> {
    let mut errors = Vec::new();
    if let Err(e) = hosts::captcha_remove() {
        errors.push(e.to_string());
    }
    if let Err(e) = hosts::remove() {
        errors.push(e.to_string());
    }
    let _ = fs::remove_file(stop_path());
    if errors.is_empty() {
        write_status("stopped", "", "");
        Ok(())
    } else {
        let detail = errors.join("；");
        write_status("error", &detail, "");
        Err(detail)
    }
}

/// 当前是否有 hosts 残留（根证书是持久安装，不算残留）。
pub fn residual() -> bool {
    hosts::captcha_status().is_some()
}

/// 本机 Root 是否已安装本项目 CA（UI 展示/卸载按钮）。
pub fn cert_installed() -> bool {
    native::cert_exists_local_machine_root(CA_CN).unwrap_or(false)
}

// ---------------------------------------------------------------- helper 入口

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperMode {
    Proxy {
        parent_pid: u32,
        /// 诊断用：不写 hosts
        no_hosts: bool,
        /// 诊断用：不装根证书（TLS 仍用临时 CA，curl --cacert 验证）
        no_cert: bool,
    },
    Cleanup,
    UninstallCert,
    ResetCert,
}

pub fn helper_args_from(args: &[String]) -> Option<HelperMode> {
    if args.iter().any(|a| a == RESET_CERT_FLAG) {
        return Some(HelperMode::ResetCert);
    }
    if args.iter().any(|a| a == UNINSTALL_CERT_FLAG) {
        return Some(HelperMode::UninstallCert);
    }
    if args.iter().any(|a| a == CLEANUP_FLAG) {
        return Some(HelperMode::Cleanup);
    }
    if args.iter().any(|a| a == HELPER_FLAG) {
        let parent_pid = args
            .iter()
            .position(|a| a == "--parent-pid")
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let no_hosts = args.iter().any(|a| a == "--no-hosts");
        let no_cert = args.iter().any(|a| a == "--no-cert");
        return Some(HelperMode::Proxy {
            parent_pid,
            no_hosts,
            no_cert,
        });
    }
    None
}

pub fn parse_helper_args() -> Option<HelperMode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|a| a == "--state-dir") {
        if let Some(dir) = args.get(pos + 1).filter(|s| !s.trim().is_empty()) {
            let _ = STATE_DIR.set(PathBuf::from(dir));
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--cdn-ip") {
        if let Some(ip) = args
            .get(pos + 1)
            .map(|s| s.trim())
            .filter(|s| s.parse::<Ipv4Addr>().is_ok())
        {
            let _ = CDN_IP.set(ip.to_string());
        }
    }
    helper_args_from(&args)
}

/// helper 入口（不进入 GUI/单实例）。
pub fn run_helper(mode: HelperMode) -> ! {
    match mode {
        HelperMode::Proxy {
            parent_pid,
            no_hosts,
            no_cert,
        } => run_proxy(parent_pid, !no_hosts, !no_cert),
        HelperMode::Cleanup => {
            let st = read_status();
            if st.active() {
                std::process::exit(2);
            }
            let code = match cleanup_direct() {
                Ok(()) => 0,
                Err(e) => {
                    diag::error("captcha", format!("cleanup failed: {e}"));
                    1
                }
            };
            std::process::exit(code);
        }
        HelperMode::UninstallCert => {
            let code = match uninstall_cert() {
                Ok(()) => 0,
                Err(e) => {
                    diag::error("captcha", format!("uninstall cert failed: {e}"));
                    1
                }
            };
            std::process::exit(code);
        }
        HelperMode::ResetCert => {
            if read_status().active() {
                std::process::exit(2);
            }
            let code = match reset_cert() {
                Ok(()) => 0,
                Err(e) => {
                    diag::error("captcha", format!("reset cert failed: {e}"));
                    1
                }
            };
            std::process::exit(code);
        }
    }
}

/// helper 失败：清理可能已写入的 hosts/证书，写 error 状态后退出。
fn fail(detail: String, manage_hosts: bool) -> ! {
    diag::error("captcha", format!("proxy failed: {detail}"));
    if manage_hosts {
        let _ = hosts::captcha_remove();
        if CDN_IP.get().is_some() {
            let _ = hosts::remove();
        }
    }
    let _ = fs::remove_file(ca_pem_path());
    write_status("error", &detail, "");
    std::process::exit(1);
}

fn parent_gone(parent_pid: u32) -> bool {
    parent_pid != 0 && !native::process_alive(parent_pid)
}

fn stop_requested() -> bool {
    stop_path().exists()
}

fn run_proxy(parent_pid: u32, manage_hosts: bool, manage_cert: bool) -> ! {
    let _ = fs::remove_file(stop_path());

    // 加速启动时先写 CDN hosts（它和验证码块独立；即使 443 被占，启动器加速仍生效）
    if let Some(ip) = CDN_IP.get() {
        match hosts::apply(ip) {
            Ok(st) => diag::info(
                "captcha",
                format!("cdn hosts applied ip={} ({})", ip, st.ip),
            ),
            Err(e) => diag::warn(
                "captcha",
                format!(
                    "cdn hosts apply failed ip={ip} hosts={} error={e}",
                    hosts::hosts_path().display()
                ),
            ),
        }
    }

    // 1. 先抢 443：抢不到说明 S302/其它代理正在用，直接报错（此时不要动别人的配置）
    let listener = match TcpListener::bind(LISTEN) {
        Ok(l) => l,
        Err(e) => {
            if read_status().active() {
                std::process::exit(2);
            }
            diag::error(
                "captcha",
                format!("监听失败 host=127.0.0.1 port=443 error={e}"),
            );
            fail(
                format!("无法监听 {LISTEN}：{e}。请先退出 S302 或其他占用 443 的程序"),
                manage_hosts,
            );
        }
    };
    let _ = listener.set_nonblocking(true);

    write_status("starting", "正在生成证书", "");

    // 2. 持久 CA（首次生成并装到本机 Root，之后复用）；诊断模式用临时证书
    let tls_config = if manage_cert {
        match ensure_persistent_tls() {
            Ok((pem, cfg)) => {
                // 公共 PEM 留给 Firefox 手动导入
                let _ = fs::write(ca_pem_path(), pem.as_bytes());
                cfg
            }
            Err(e) => fail(e, manage_hosts),
        }
    } else {
        match build_ephemeral_tls() {
            Ok((pem, cfg)) => {
                let _ = fs::write(ca_pem_path(), pem.as_bytes());
                cfg
            }
            Err(e) => fail(e, manage_hosts),
        }
    };

    // 3. 探测国内上游节点
    write_status("starting", "正在探测国内节点", "");
    let upstream = match pick_upstream() {
        Some(ip) => ip,
        None => fail(
            "国内 Google 节点都不可用，请检查网络或稍后重试".to_string(),
            manage_hosts,
        ),
    };

    // 4. 清掉上一次崩溃留下的 hosts，再写本次的
    if manage_hosts {
        let _ = hosts::captcha_remove();
        if let Err(e) = hosts::captcha_apply() {
            fail(format!("写入 hosts 失败：{e}"), manage_hosts);
        }
    }

    // 5. 上游客户端固定解析到选中的 IP，URL/Host/SNI 仍是 www.recaptcha.net
    let client = match Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none())
        .resolve(UPSTREAM_HOST, SocketAddr::from((upstream, 443)))
        .build()
    {
        Ok(c) => Arc::new(c),
        Err(e) => fail(format!("创建上游客户端失败: {e}"), manage_hosts),
    };

    write_status("ready", "", &upstream.to_string());
    diag::note(
        "captcha",
        format!(
            "proxy ready on {LISTEN}, upstream {upstream}, user={:?} profile={:?} elevated={} appcontainer={} bits={}",
            std::env::var("USERNAME").ok(),
            std::env::var("USERPROFILE").ok(),
            native::is_elevated(),
            native::is_app_container(),
            std::mem::size_of::<usize>() * 8
        ),
    );

    let tls_config = Arc::new(tls_config);
    let mut last_beat = Instant::now();

    // 6. 接受连接；同时监督父进程/stop 文件
    loop {
        if stop_requested() || parent_gone(parent_pid) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                // Windows 上 accept 出来的 socket 会继承监听 socket 的非阻塞模式；
                // 不显式改回阻塞，TLS read 会一直返回 WSAEWOULDBLOCK(10035)。
                let _ = stream.set_nonblocking(false);
                let cfg = Arc::clone(&tls_config);
                let cli = Arc::clone(&client);
                std::thread::spawn(move || {
                    if let Err(e) = handle_client(stream, cfg, cli) {
                        log_error(format!("client error: {e}"));
                    }
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
        if last_beat.elapsed() >= Duration::from_secs(2) {
            write_status("ready", "", &upstream.to_string());
            last_beat = Instant::now();
        }
    }

    // 7. 收尾：先关监听，再恢复 hosts（根证书保留，下次直接复用）
    drop(listener);
    if manage_hosts {
        let _ = hosts::captcha_remove();
        if CDN_IP.get().is_some() {
            let _ = hosts::remove();
        }
    }
    if !manage_cert {
        let _ = fs::remove_file(ca_pem_path());
    }
    let _ = fs::remove_file(stop_path());
    write_status("stopped", "", "");
    diag::info("captcha", "proxy stopped");
    std::process::exit(0);
}

// ---------------------------------------------------------------- 持久 CA / TLS

/// 一份 CA + 叶子证书材料（CA 私钥签发完叶子即丢弃，不落盘）。
struct Material {
    ca_der: Vec<u8>,
    ca_pem: String,
    leaf_der: Vec<u8>,
    leaf_key: Vec<u8>,
}

fn program_data_dir() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

fn ca_dir() -> PathBuf {
    program_data_dir().join(CA_DIR_PARENT).join(CA_DIR_NAME)
}

fn generate_material() -> Result<Material, String> {
    use rcgen::{
        date_time_ymd, BasicConstraints, CertificateParams, DistinguishedName, DnType,
        ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, KeyPair, KeyUsagePurpose, NameConstraints,
    };

    // 只启用 ring 一个 provider；已安装时返回 Err，忽略即可。
    let _ = rustls::crypto::ring::default_provider().install_default();

    let mut ca = CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
    ca.distinguished_name = DistinguishedName::new();
    ca.distinguished_name.push(DnType::CommonName, CA_CN);
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    // 即使私钥泄露，也签不出这 4 个域名以外的证书
    ca.name_constraints = Some(NameConstraints {
        permitted_subtrees: SANS
            .iter()
            .map(|s| GeneralSubtree::DnsName((*s).to_string()))
            .collect(),
        excluded_subtrees: Vec::new(),
    });
    ca.not_before = date_time_ymd(2024, 1, 1);
    ca.not_after = date_time_ymd(2036, 1, 1);
    let ca_key = KeyPair::generate().map_err(|e| format!("生成 CA 私钥失败: {e}"))?;
    let ca_cert = ca
        .self_signed(&ca_key)
        .map_err(|e| format!("签发 CA 证书失败: {e}"))?;

    let mut leaf = CertificateParams::new(SANS.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .map_err(|e| e.to_string())?;
    leaf.distinguished_name = DistinguishedName::new();
    leaf.distinguished_name
        .push(DnType::CommonName, "www.google.com");
    leaf.is_ca = IsCa::NoCa;
    leaf.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.use_authority_key_identifier_extension = true;
    leaf.not_before = date_time_ymd(2024, 1, 1);
    leaf.not_after = date_time_ymd(2036, 1, 1);
    let leaf_key = KeyPair::generate().map_err(|e| format!("生成站点私钥失败: {e}"))?;
    let leaf_cert = leaf
        .signed_by(&leaf_key, &ca_cert, &ca_key)
        .map_err(|e| format!("签发站点证书失败: {e}"))?;

    Ok(Material {
        ca_der: ca_cert.der().to_vec(),
        ca_pem: ca_cert.pem(),
        leaf_der: leaf_cert.der().to_vec(),
        leaf_key: leaf_key.serialize_der(),
    })
}

fn tls_from_leaf(leaf_der: &[u8], leaf_key: &[u8]) -> Result<rustls::ServerConfig, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let chain = vec![CertificateDer::from(leaf_der.to_vec())];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.to_vec()));
    let mut config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|e| format!("TLS 配置失败: {e}"))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// 诊断模式：一次性 CA + 叶子（不落盘、不装证书），返回 CA PEM 供 curl --cacert。
fn build_ephemeral_tls() -> Result<(String, rustls::ServerConfig), String> {
    let m = generate_material()?;
    let cfg = tls_from_leaf(&m.leaf_der, &m.leaf_key)?;
    Ok((m.ca_pem, cfg))
}

fn load_persistent_from(dir: &Path) -> Option<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    // ca.pem 用于首次安装；缺了就当这套材料不完整，重新生成
    if !dir.join("ca.pem").is_file() {
        return None;
    }
    let leaf_path = dir.join(LEAF_CERT_FILE);
    let meta = fs::metadata(&leaf_path).ok()?;
    // 证书 2036 年到期；超过 9 年就重新生成，避免服务过期证书
    if meta
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|age| age.as_secs() > 9 * 365 * 86400)
        .unwrap_or(false)
    {
        return None;
    }
    let ca = fs::read(dir.join(CA_CERT_FILE)).ok()?;
    let leaf = fs::read(&leaf_path).ok()?;
    let key = fs::read(dir.join(LEAF_KEY_FILE)).ok()?;
    if ca.is_empty() || leaf.is_empty() || key.is_empty() {
        return None;
    }
    Some((ca, leaf, key))
}

fn save_persistent_to(dir: &Path, m: &Material) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建证书目录失败: {e}"))?;
    fs::write(dir.join(CA_CERT_FILE), &m.ca_der).map_err(|e| format!("写 CA 证书失败: {e}"))?;
    fs::write(dir.join("ca.pem"), m.ca_pem.as_bytes())
        .map_err(|e| format!("写 CA PEM 失败: {e}"))?;
    fs::write(dir.join(LEAF_CERT_FILE), &m.leaf_der).map_err(|e| format!("写站点证书失败: {e}"))?;
    fs::write(dir.join(LEAF_KEY_FILE), &m.leaf_key).map_err(|e| format!("写站点私钥失败: {e}"))?;
    Ok(())
}

/// ProgramData\TrovePalTools\captcha-ca 只允许 SYSTEM/Administrators 访问。
#[cfg(windows)]
fn lock_dir(dir: &Path) -> Result<(), String> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::process::CommandExt;

    if dir.exists() {
        let md = fs::symlink_metadata(dir).map_err(|e| format!("读取证书目录失败: {e}"))?;
        if md.file_attributes() & 0x400 != 0 {
            return Err(format!(
                "证书目录是链接/重解析点，拒绝使用：{}",
                dir.display()
            ));
        }
    }
    fs::create_dir_all(dir).map_err(|e| format!("创建证书目录失败: {e}"))?;

    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let icacls = root.join("System32").join("icacls.exe");
    let run = |args: &[&std::ffi::OsStr]| -> Result<(), String> {
        let out = Command::new(&icacls)
            .arg(dir)
            .args(args)
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| format!("启动 icacls 失败: {e}"))?;
        if !out.status.success() {
            let msg = String::from_utf8_lossy(&out.stderr);
            return Err(format!("设置证书目录权限失败: {}", msg.trim()));
        }
        Ok(())
    };
    // 目录属主改为 Administrators，之后普通用户无法改 ACL/删除/换成链接
    run(&[
        std::ffi::OsStr::new("/setowner"),
        std::ffi::OsStr::new("*S-1-5-32-544"),
    ])?;
    run(&[
        std::ffi::OsStr::new("/inheritance:r"),
        std::ffi::OsStr::new("/grant:r"),
        std::ffi::OsStr::new("*S-1-5-18:(OI)(CI)F"),
        std::ffi::OsStr::new("*S-1-5-32-544:(OI)(CI)F"),
    ])?;
    Ok(())
}

fn ensure_secure_dirs() -> Result<(), String> {
    let parent = program_data_dir().join(CA_DIR_PARENT);
    #[cfg(windows)]
    {
        lock_dir(&parent)?;
        lock_dir(&parent.join(CA_DIR_NAME))?;
    }
    #[cfg(not(windows))]
    {
        fs::create_dir_all(parent.join(CA_DIR_NAME))
            .map_err(|e| format!("创建证书目录失败: {e}"))?;
    }
    Ok(())
}

fn load_persistent() -> Option<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    load_persistent_from(&ca_dir())
}

fn save_persistent(m: &Material) -> Result<(), String> {
    ensure_secure_dirs()?;
    save_persistent_to(&ca_dir(), m)
}

fn ensure_ca_installed(ca_der: &[u8]) -> Result<(), String> {
    let thumb = native::cert_thumbprint(ca_der);
    if native::cert_thumb_installed_local_machine(&thumb) {
        return Ok(());
    }
    // 换了新 CA：先清掉同主题旧证书，避免旧 CA 继续被信任
    let _ = native::cert_remove_local_machine_root(CA_CN);
    native::cert_install_local_machine_root(ca_der).map_err(|e| {
        diag::error(
            "captcha",
            format!("安装本机根证书失败 thumb={thumb} error={e}"),
        );
        e
    })?;
    if !native::cert_thumb_installed_local_machine(&thumb) {
        diag::error("captcha", format!("安装本机根证书后校验失败 thumb={thumb}"));
        return Err("根证书安装后未在本机存储中找到".to_string());
    }
    diag::info(
        "captcha",
        format!("installed local-machine CA thumb={thumb}"),
    );
    Ok(())
}

/// 加载持久 CA（没有/损坏就生成一次），确保本机 Root 已安装，返回 TLS 配置。
fn ensure_persistent_tls() -> Result<(String, rustls::ServerConfig), String> {
    if let Some((ca_der, leaf_der, leaf_key)) = load_persistent() {
        if let Ok(cfg) = tls_from_leaf(&leaf_der, &leaf_key) {
            ensure_ca_installed(&ca_der)?;
            let pem = fs::read_to_string(ca_dir().join("ca.pem")).unwrap_or_default();
            return Ok((pem, cfg));
        }
    }
    let material = generate_material()?;
    save_persistent(&material)?;
    ensure_ca_installed(&material.ca_der)?;
    let cfg = tls_from_leaf(&material.leaf_der, &material.leaf_key)?;
    Ok((material.ca_pem, cfg))
}

/// 卸载持久 CA：移除本机 Root 里所有同主题证书 + 删除证书目录（需管理员）。
fn uninstall_cert() -> Result<(), String> {
    native::cert_remove_local_machine_root(CA_CN)?;
    let dir = ca_dir();
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("删除证书目录失败: {e}"))?;
    }
    diag::info("captcha", "uninstalled persistent CA");
    Ok(())
}

/// 重置持久 CA：删旧证书/旧文件 → 生成并安装一套新的（需管理员）。
fn reset_cert() -> Result<(), String> {
    uninstall_cert()?;
    let material = generate_material()?;
    save_persistent(&material)?;
    ensure_ca_installed(&material.ca_der)?;
    // 更新给 Firefox/旧浏览器手动导入的公共 PEM
    let _ = fs::write(ca_pem_path(), material.ca_pem.as_bytes());
    diag::info("captcha", "reset persistent CA");
    Ok(())
}

/// App 侧：管理员重置根证书（UAC；关闭状态下执行，完成后新证书已安装）。
pub fn reset_cert_elevated() -> Result<(), String> {
    if native::is_elevated() {
        return reset_cert();
    }
    let exe = std::env::current_exe().map_err(|e| format!("取当前程序路径失败: {e}"))?;
    let params = format!(
        "{RESET_CERT_FLAG} --state-dir \"{}\"",
        state_dir().display()
    );
    match native::runas_wait(&exe, &params) {
        Ok(0) => Ok(()),
        Ok(2) => Err("验证码加速正在运行，请先关闭开关".to_string()),
        Ok(code) => Err(format!("重置 helper 退出码 {code}")),
        Err(native::RunAsError::Cancelled) => Err("已取消管理员授权".to_string()),
        Err(native::RunAsError::Failed(msg)) => Err(msg),
    }
}

/// App 侧：管理员卸载持久根证书（UAC）。
pub fn uninstall_cert_elevated() -> Result<(), String> {
    if native::is_elevated() {
        return uninstall_cert();
    }
    let exe = std::env::current_exe().map_err(|e| format!("取当前程序路径失败: {e}"))?;
    match native::runas_wait(&exe, UNINSTALL_CERT_FLAG) {
        Ok(0) => Ok(()),
        Ok(code) => Err(format!("卸载 helper 退出码 {code}")),
        Err(native::RunAsError::Cancelled) => Err("已取消管理员授权".to_string()),
        Err(native::RunAsError::Failed(msg)) => Err(msg),
    }
}

fn upstream_ok(ip: Ipv4Addr) -> bool {
    let Ok(client) = Client::builder()
        .timeout(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(4))
        .resolve(UPSTREAM_HOST, SocketAddr::from((ip, 443)))
        .build()
    else {
        return false;
    };
    let url = format!("https://{UPSTREAM_HOST}/recaptcha/api.js");
    client
        .get(url)
        .send()
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

/// 并行探测，第一个成功即返回（其余线程自行结束）。
fn pick_upstream() -> Option<Ipv4Addr> {
    let (tx, rx) = std::sync::mpsc::channel();
    for ip in UPSTREAM_IPS {
        let Ok(addr) = ip.parse::<Ipv4Addr>() else {
            continue;
        };
        let tx = tx.clone();
        std::thread::spawn(move || {
            if upstream_ok(addr) {
                let _ = tx.send(addr);
            }
        });
    }
    drop(tx);
    rx.recv_timeout(Duration::from_secs(9)).ok()
}

// ---------------------------------------------------------------- HTTP 反代

#[derive(Debug)]
struct RequestHead {
    method: String,
    target: String,
    headers: Vec<(String, Vec<u8>)>,
}

enum Parsed {
    Partial,
    Complete(RequestHead, usize),
    Bad,
}

fn parse_head(buf: &[u8]) -> Parsed {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut req = httparse::Request::new(&mut headers);
    match req.parse(buf) {
        Ok(httparse::Status::Partial) => Parsed::Partial,
        Ok(httparse::Status::Complete(n)) => {
            let method = req.method.unwrap_or("").to_string();
            let target = req.path.unwrap_or("").to_string();
            let headers = req
                .headers
                .iter()
                .map(|h| (h.name.to_ascii_lowercase(), h.value.to_vec()))
                .collect();
            Parsed::Complete(
                RequestHead {
                    method,
                    target,
                    headers,
                },
                n,
            )
        }
        Err(_) => Parsed::Bad,
    }
}

fn host_of(headers: &[(String, Vec<u8>)]) -> Option<String> {
    let raw = headers
        .iter()
        .find(|(k, _)| k == "host")
        .map(|(_, v)| String::from_utf8_lossy(v).to_string())?;
    let host = raw.trim().trim_end_matches('.');
    let host = host.split(':').next().unwrap_or(host);
    Some(host.to_ascii_lowercase())
}

fn host_allowed(host: &str) -> bool {
    matches!(
        host,
        "www.google.com" | "www.recaptcha.net" | "recaptcha.net" | "recaptcha.google.com"
    )
}

/// 取 origin-form 的 path（含查询串）；绝对形式也兼容。
fn request_path(target: &str) -> Option<String> {
    if target.starts_with('/') {
        return Some(target.to_string());
    }
    let pos = target.find("://")?;
    let rest = &target[pos + 3..];
    match rest.find('/') {
        Some(i) => Some(rest[i..].to_string()),
        None => Some("/".to_string()),
    }
}

fn content_length(headers: &[(String, Vec<u8>)]) -> Option<usize> {
    headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| std::str::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
}

fn has_chunked(headers: &[(String, Vec<u8>)]) -> bool {
    headers.iter().any(|(k, v)| {
        k == "transfer-encoding"
            && String::from_utf8_lossy(v)
                .to_ascii_lowercase()
                .contains("chunked")
    })
}

fn skip_request_header(name: &str) -> bool {
    name.starts_with(':')
        || matches!(
            name,
            "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "accept-encoding"
                | "proxy-connection"
                | "keep-alive"
                | "upgrade"
                | "te"
                | "trailer"
                | "expect"
        )
}

fn skip_response_header(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "content-length"
            | "transfer-encoding"
            | "proxy-connection"
            | "keep-alive"
            | "upgrade"
            | "te"
            | "trailer"
            // 避免浏览器缓存 Alt-Svc 后去试 QUIC（本机没有 UDP 443）
            | "alt-svc"
    )
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        421 => "Misdirected Request",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "OK",
    }
}

fn write_response(
    tls: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    code: u16,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
) -> io::Result<()> {
    let no_body = matches!(code, 204 | 304) || (100..200).contains(&code);
    let mut out = Vec::with_capacity(512 + body.len());
    out.extend_from_slice(format!("HTTP/1.1 {code} {}\r\n", reason(code)).as_bytes());
    for (k, v) in headers {
        if skip_response_header(k) {
            continue;
        }
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(v);
        out.extend_from_slice(b"\r\n");
    }
    if !no_body {
        out.extend_from_slice(format!("content-length: {}\r\n", body.len()).as_bytes());
    }
    out.extend_from_slice(b"connection: close\r\n\r\n");
    if !no_body {
        out.extend_from_slice(body);
    }
    tls.write_all(&out)?;
    tls.flush()?;
    tls.conn.send_close_notify();
    let _ = tls.flush();
    Ok(())
}

fn write_text(
    tls: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    code: u16,
    msg: &str,
) -> io::Result<()> {
    let headers = vec![(
        "content-type".to_string(),
        b"text/plain; charset=utf-8".to_vec(),
    )];
    write_response(tls, code, &headers, msg.as_bytes())
}

static LAST_ERR: AtomicI64 = AtomicI64::new(0);

fn log_error(msg: String) {
    let now = util::now_unix();
    let last = LAST_ERR.load(Ordering::Relaxed);
    if now.saturating_sub(last) >= 30
        && LAST_ERR
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        diag::error("captcha", diag::redact_text(&msg));
    }
}

fn handle_client(
    stream: TcpStream,
    config: Arc<rustls::ServerConfig>,
    client: Arc<Client>,
) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_nodelay(true);

    let conn = rustls::ServerConnection::new(config)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let mut tls = rustls::StreamOwned::new(conn, stream);

    let mut buf: Vec<u8> = Vec::with_capacity(8192);
    let mut tmp = [0u8; 8192];
    let (head, header_len) = loop {
        let n = match tls.read(&mut tmp) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) => return Err(e),
        };
        buf.extend_from_slice(&tmp[..n]);
        match parse_head(&buf) {
            Parsed::Partial => {
                if buf.len() > MAX_REQUEST_HEAD {
                    write_text(&mut tls, 431, "TrovePal: request header too large")?;
                    return Ok(());
                }
            }
            Parsed::Bad => {
                write_text(&mut tls, 400, "TrovePal: bad request")?;
                return Ok(());
            }
            Parsed::Complete(head, n) => break (head, n),
        }
    };

    if std::env::var("TROVEPAL_CAPTCHA_DEBUG").as_deref() == Ok("1") {
        diag::note(
            "captcha",
            format!(
                "request {} {} host={:?}",
                head.method,
                head.target,
                host_of(&head.headers)
            ),
        );
    }
    let Some(host) = host_of(&head.headers) else {
        write_text(&mut tls, 400, "TrovePal: missing Host")?;
        return Ok(());
    };
    if !host_allowed(&host) {
        write_text(&mut tls, 421, "TrovePal: host not proxied")?;
        return Ok(());
    }
    let Some(path) = request_path(&head.target) else {
        write_text(&mut tls, 400, "TrovePal: bad target")?;
        return Ok(());
    };
    if !(path == "/recaptcha" || path.starts_with("/recaptcha/") || path.starts_with("/recaptcha?"))
    {
        write_text(
            &mut tls,
            404,
            "TrovePal Tools：此域名仅加速 Google reCAPTCHA（/recaptcha/*）。关闭验证码加速即可恢复正常访问。",
        )?;
        return Ok(());
    }
    if has_chunked(&head.headers) {
        write_text(&mut tls, 400, "TrovePal: chunked request unsupported")?;
        return Ok(());
    }
    let body_len = content_length(&head.headers).unwrap_or(0);
    if body_len > MAX_REQUEST_BODY {
        write_text(&mut tls, 413, "TrovePal: request body too large")?;
        return Ok(());
    }
    while buf.len() < header_len + body_len {
        let n = match tls.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(e),
        };
        buf.extend_from_slice(&tmp[..n]);
    }
    if buf.len() < header_len + body_len {
        write_text(&mut tls, 400, "TrovePal: incomplete body")?;
        return Ok(());
    }
    let body = &buf[header_len..header_len + body_len];

    // 上游固定用 recaptcha.net 的 Host/SNI；Origin/Referer/Cookie 原样透传，
    // reCAPTCHA 的站点校验依赖 Origin/Referer。
    let url = format!("https://{UPSTREAM_HOST}{path}");
    let method =
        reqwest::Method::from_bytes(head.method.as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut rb = client.request(method, &url);
    for (k, v) in &head.headers {
        if skip_request_header(k) {
            continue;
        }
        let Ok(name) = HeaderName::from_bytes(k.as_bytes()) else {
            continue;
        };
        let Ok(value) = HeaderValue::from_bytes(v) else {
            continue;
        };
        rb = rb.header(name, value);
    }
    if !body.is_empty() {
        rb = rb.body(body.to_vec());
    }
    let resp = match rb.send() {
        Ok(r) => r,
        Err(e) => {
            log_error(format!(
                "upstream host={UPSTREAM_HOST} port=443 url={} failed: {e}",
                diag::redact_url(&url)
            ));
            write_text(&mut tls, 502, "TrovePal: upstream recaptcha unavailable")?;
            return Ok(());
        }
    };
    let code = resp.status().as_u16();
    let headers: Vec<(String, Vec<u8>)> = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
        .collect();
    let resp_body = match resp.bytes() {
        Ok(b) => b,
        Err(e) => {
            log_error(format!(
                "upstream body host={UPSTREAM_HOST} port=443 failed: {e}"
            ));
            write_text(&mut tls, 502, "TrovePal: upstream body failed")?;
            return Ok(());
        }
    };
    write_response(&mut tls, code, &headers, &resp_body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_path_forms() {
        assert_eq!(
            request_path("/recaptcha/api.js").as_deref(),
            Some("/recaptcha/api.js")
        );
        assert_eq!(
            request_path("https://www.google.com/recaptcha/api2/anchor?k=1").as_deref(),
            Some("/recaptcha/api2/anchor?k=1")
        );
        assert_eq!(request_path("https://www.google.com").as_deref(), Some("/"));
        assert_eq!(request_path("garbage"), None);
    }

    #[test]
    fn host_allowlist() {
        assert!(host_allowed("www.google.com"));
        assert!(host_allowed("www.recaptcha.net"));
        assert!(host_allowed("recaptcha.net"));
        assert!(host_allowed("recaptcha.google.com"));
        assert!(!host_allowed("google.com"));
        assert!(!host_allowed("evil.com"));

        let h = vec![("host".to_string(), b"www.google.com:443".to_vec())];
        assert_eq!(host_of(&h).as_deref(), Some("www.google.com"));
        let h = vec![("host".to_string(), b"WWW.RECAPTCHA.NET.".to_vec())];
        assert_eq!(host_of(&h).as_deref(), Some("www.recaptcha.net"));
        assert_eq!(host_of(&[]), None);
    }

    #[test]
    fn parse_head_reads_request() {
        let raw = b"POST /recaptcha/api2/reload HTTP/1.1\r\nHost: www.google.com\r\nContent-Length: 3\r\n\r\nabc";
        match parse_head(raw) {
            Parsed::Complete(h, n) => {
                assert_eq!(h.method, "POST");
                assert_eq!(h.target, "/recaptcha/api2/reload");
                assert!(h
                    .headers
                    .iter()
                    .any(|(k, v)| k == "host" && v == b"www.google.com"));
                assert_eq!(n, raw.len() - 3);
            }
            _ => panic!("expected complete"),
        }
        assert!(matches!(
            parse_head(b"GET / HTTP/1.1\r\nHost: x"),
            Parsed::Partial
        ));
    }

    #[test]
    fn status_parse_and_freshness() {
        let now = util::now_unix();
        let st = parse_status(&format!(
            "state=ready\ndetail=\nupstream=1.2.3.4\npid=42\ntick={now}\n"
        ));
        assert_eq!(st.state, "ready");
        assert_eq!(st.upstream, "1.2.3.4");
        assert_eq!(st.pid, 42);
        assert!(st.active());
        let old = parse_status("state=ready\npid=1\ntick=1\n");
        assert!(!old.active());
        assert!(!old.fresh());
        let err = parse_status("state=error\ndetail=boom\n");
        assert_eq!(err.detail, "boom");
    }

    #[test]
    fn helper_args_parse() {
        let a = vec![
            HELPER_FLAG.to_string(),
            "--parent-pid".to_string(),
            "99".to_string(),
        ];
        assert_eq!(
            helper_args_from(&a),
            Some(HelperMode::Proxy {
                parent_pid: 99,
                no_hosts: false,
                no_cert: false,
            })
        );
        let b = vec![CLEANUP_FLAG.to_string()];
        assert_eq!(helper_args_from(&b), Some(HelperMode::Cleanup));
        let c = vec![UNINSTALL_CERT_FLAG.to_string()];
        assert_eq!(helper_args_from(&c), Some(HelperMode::UninstallCert));
        assert_eq!(helper_args_from(&[]), None);
    }

    #[test]
    fn material_builds_and_persists() {
        let m = generate_material().expect("material");
        assert!(!m.ca_der.is_empty());
        assert!(m.ca_pem.contains("BEGIN CERTIFICATE"));
        assert!(!m.leaf_der.is_empty());
        assert!(!m.leaf_key.is_empty());
        assert_eq!(native::cert_thumbprint(&m.ca_der).len(), 40);
        let cfg = tls_from_leaf(&m.leaf_der, &m.leaf_key).expect("tls");
        assert!(!cfg.alpn_protocols.is_empty());

        let dir = std::env::temp_dir().join(format!("trovepal-ca-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save_persistent_to(&dir, &m).expect("save");
        let (ca, leaf, key) = load_persistent_from(&dir).expect("load");
        assert_eq!(ca, m.ca_der);
        assert_eq!(leaf, m.leaf_der);
        assert_eq!(key, m.leaf_key);
        tls_from_leaf(&leaf, &key).expect("reload tls");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真机（需管理员）：装/删本机 Root + 持久文件目录。
    #[test]
    #[ignore = "需要管理员权限"]
    fn live_local_machine_cert_roundtrip() {
        let m = generate_material().expect("material");
        let dir = ca_dir();
        ensure_secure_dirs().expect("secure dirs");
        save_persistent_to(&dir, &m).expect("save");
        native::cert_install_local_machine_root(&m.ca_der).expect("install");
        let thumb = native::cert_thumbprint(&m.ca_der);
        assert!(native::cert_thumb_installed_local_machine(&thumb));
        assert!(cert_installed());
        uninstall_cert().expect("uninstall");
        assert!(!cert_installed());
    }

    /// 真机联网：确认至少一个国内节点能把 www.recaptcha.net 的 api.js 拉下来。
    #[test]
    #[ignore = "需要真实网络"]
    fn live_upstream_reachable() {
        for raw in UPSTREAM_IPS {
            let Ok(ip) = raw.parse::<Ipv4Addr>() else {
                continue;
            };
            if upstream_ok(ip) {
                println!("upstream ok: {ip}");
                return;
            }
        }
        panic!("no upstream node reachable");
    }

    #[test]
    fn thumbprint_is_uppercase_sha1() {
        assert_eq!(
            native::cert_thumbprint(b"abc"),
            "A9993E364706816ABA3E25717850C26C9CD0D89D"
        );
    }

    #[test]
    fn material_covers_all_hosts() {
        assert!(SANS.contains(&"www.google.com"));
        assert!(SANS.contains(&"www.recaptcha.net"));
        assert!(SANS.contains(&"recaptcha.net"));
        assert!(SANS.contains(&"recaptcha.google.com"));
    }
}
