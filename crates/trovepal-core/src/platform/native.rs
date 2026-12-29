//! Windows 原生能力:进程枚举/结束、注册表(游戏目录/协议/AUMID)、提权检测、
//! 工作集裁剪、窗口激活与图标、shell 打开路径。
//!
//! 这里直接手写 `extern "system"` 声明而不用 `windows-sys` 的封装层,
//! 原因是类型别名(HANDLE/HWND 在 isize 与裸指针之间反复变动)会让移植代码
//! 在不同版本间反复失效;手写声明一次定型,只用最基本的 Win32 函数。

#![allow(non_snake_case, non_camel_case_types, dead_code)]

#[cfg(windows)]
mod win {
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

#[cfg(windows)]
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_32KEY,
    KEY_WOW64_64KEY,
};
#[cfg(windows)]
use winreg::RegKey;

type Handle = isize;
pub type Hwnd = isize;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProcessEntry32W {
    pub dw_size: u32,
    pub cnt_usage: u32,
    pub th32_process_id: u32,
    pub th32_default_heap_id: usize,
    pub th32_module_id: u32,
    pub cnt_threads: u32,
    pub th32_parent_process_id: u32,
    pub pc_pri_class_base: i32,
    pub dw_flags: u32,
    pub sz_exe_file: [u16; 260],
}

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const INVALID_HANDLE_VALUE: Handle = -1;
const ERROR_ALREADY_EXISTS: u32 = 183;

const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ELEVATION: u32 = 20;

const SW_SHOW: i32 = 5;
const SW_RESTORE: i32 = 9;
const HWND_TOPMOST: Hwnd = -1;
const HWND_NOTOPMOST: Hwnd = -2;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_SHOWWINDOW: u32 = 0x0040;
const ASFW_ANY: u32 = u32::MAX;
const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const ICON_SMALL2: usize = 2;
const IMAGE_ICON: u32 = 1;
const LR_LOADFROMFILE: u32 = 0x0010;
const GCLP_HICON: i32 = -14;
const GCLP_HICONSM: i32 = -34;

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *mut c_void, owner: i32, name: *const u16) -> Handle;
    fn GetLastError() -> u32;
    fn CloseHandle(h: Handle) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn TerminateProcess(h: Handle, code: u32) -> i32;
    fn QueryFullProcessImageNameW(h: Handle, flags: u32, buf: *mut u16, size: *mut u32) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentProcessId() -> u32;
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(
        token: Handle,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret: *mut u32,
    ) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Process32FirstW(snap: Handle, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snap: Handle, entry: *mut ProcessEntry32W) -> i32;
    fn SetProcessWorkingSetSize(h: Handle, min: usize, max: usize) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
    fn GetProcessId(h: Handle) -> u32;
    fn GetCurrentThreadId() -> u32;
}

/// SHELLEXECUTEINFOW（x64 下 cbSize = 112；与 shell32 的 ABI 对齐）。
#[repr(C)]
struct ShellExecuteInfoW {
    cb_size: u32,
    f_mask: u32,
    hwnd: Hwnd,
    lp_verb: *const u16,
    lp_file: *const u16,
    lp_parameters: *const u16,
    lp_directory: *const u16,
    n_show: i32,
    h_inst_app: Handle,
    lp_id_list: *mut c_void,
    lp_class: *const u16,
    h_key_class: Handle,
    dw_hot_key: u32,
    h_icon: Handle,
    h_process: Handle,
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteExW(info: *mut ShellExecuteInfoW) -> i32;
}

// ===================== 证书存储（本机 Root，持久 CA） =====================
//
// 网站验证码代理使用一个**持久**的本地 CA：首次启用时生成并装进本机 Root
// （所有用户），之后每次启动直接复用，不再写/删证书；UI 提供“卸载根证书”。
//
// 安装/删除都走系统自带 certutil（实测静默、无“根证书存储”窗口，能正确写入
// 被系统/安全软件保护的物理存储；CryptoAPI 的 CertAdd/CertDelete 会弹窗）。
// 私钥由调用方存到 ProgramData 并加管理员 ACL；本模块只处理证书本身。

const CERT_ROOT_STORE: &str = r"Software\Microsoft\SystemCertificates\Root\Certificates";

fn certutil_path() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
        .join("certutil.exe")
}

#[cfg(windows)]
fn certutil(args: &[&std::ffi::OsStr]) -> Result<std::process::Output, String> {
    use std::os::windows::process::CommandExt;
    Command::new(certutil_path())
        .args(args)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map_err(|e| format!("启动 certutil 失败: {e}"))
}

// 静默装本机 Root：CryptUIWizImport 的 NO_UI + IMPORT_TO_LOCALMACHINE
// 是微软文档/社区验证过的无提示组合（CertAdd 与 certutil 的 CurrentUser
// 路径会弹安全警告；certutil 机器存储虽大概率静默，这里用官方组合更稳）。
#[repr(C)]
struct CryptUiWizImportSrcInfo {
    dw_size: u32,
    dw_subject_choice: u32,
    p_cert_context: *mut c_void,
    dw_flags: u32,
    _pad: u32,
    pwsz_password: *const u16,
}

#[link(name = "crypt32")]
extern "system" {
    fn CertOpenStore(
        provider: *const u16,
        encoding: u32,
        hprov: usize,
        flags: u32,
        para: *const c_void,
    ) -> *mut c_void;
    fn CertCloseStore(store: *mut c_void, flags: u32) -> i32;
    fn CertCreateCertificateContext(encoding: u32, data: *const u8, len: u32) -> *mut c_void;
    fn CertFreeCertificateContext(ctx: *mut c_void) -> i32;
}

#[link(name = "cryptui")]
extern "system" {
    fn CryptUIWizImport(
        flags: u32,
        hwnd: Hwnd,
        title: *const u16,
        src: *const CryptUiWizImportSrcInfo,
        store: *mut c_void,
    ) -> i32;
}

const CERT_STORE_PROV_SYSTEM_W: usize = 10;
const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;
const CRYPTUI_WIZ_NO_UI: u32 = 0x0001;
const CRYPTUI_WIZ_IMPORT_TO_LOCALMACHINE: u32 = 0x0010_0000;
const CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_CONTEXT: u32 = 2;
const X509_ASN_ENCODING: u32 = 0x0000_0001;
const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;

/// Windows 证书存储的缩略图：SHA1(DER) 大写十六进制。
pub fn cert_thumbprint(der: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(der);
    h.finalize().iter().map(|b| format!("{b:02X}")).collect()
}

fn blob_contains_subject(blob: &[u8], subject: &str) -> bool {
    let utf8 = subject.as_bytes();
    if !utf8.is_empty() && blob.windows(utf8.len()).any(|w| w == utf8) {
        return true;
    }
    let mut utf16 = Vec::with_capacity(subject.len() * 2);
    for unit in subject.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    !utf16.is_empty() && blob.windows(utf16.len()).any(|w| w == utf16)
}

#[cfg(windows)]
fn local_machine_root() -> Result<RegKey, String> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(CERT_ROOT_STORE, KEY_READ | KEY_WOW64_64KEY)
        .map_err(|e| format!("打开本机根证书存储失败: {e}"))
}

/// 本机 Root 里是否已有这个缩略图的证书（helper 用来判断“已装过，跳过”）。
#[cfg(windows)]
pub fn cert_thumb_installed_local_machine(thumb: &str) -> bool {
    let path = format!(r"{CERT_ROOT_STORE}\{thumb}");
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY)
        .is_ok()
}

#[cfg(not(windows))]
pub fn cert_thumb_installed_local_machine(_thumb: &str) -> bool {
    false
}

/// 本机 Root 里是否有指定主题的证书（UI 展示“已安装/未安装”，普通权限可读）。
#[cfg(windows)]
pub fn cert_exists_local_machine_root(subject: &str) -> Result<bool, String> {
    let root = match local_machine_root() {
        Ok(k) => k,
        Err(e) if e.contains("找不到") || e.contains("not found") => return Ok(false),
        Err(e) => return Err(e),
    };
    for name in root.enum_keys().flatten() {
        let Ok(key) = root.open_subkey_with_flags(&name, KEY_READ) else {
            continue;
        };
        let Ok(blob) = key.get_raw_value("Blob") else {
            continue;
        };
        if blob_contains_subject(&blob.bytes, subject) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(not(windows))]
pub fn cert_exists_local_machine_root(_subject: &str) -> Result<bool, String> {
    Ok(false)
}

/// 把 DER 证书静默装进本机 Root（需管理员；NO_UI 无安全警告）。
pub fn cert_install_local_machine_root(der: &[u8]) -> Result<(), String> {
    #[cfg(target_pointer_width = "64")]
    debug_assert_eq!(std::mem::size_of::<CryptUiWizImportSrcInfo>(), 32);
    if der.is_empty() {
        return Err("证书 DER 长度无效".to_string());
    }
    let name = wide("Root");
    let store = unsafe {
        CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W as *const u16,
            0,
            0,
            CERT_SYSTEM_STORE_LOCAL_MACHINE,
            name.as_ptr() as *const c_void,
        )
    };
    if store.is_null() {
        let err = unsafe { GetLastError() };
        return Err(format!("打开本机根证书存储失败（错误码 {err}）"));
    }
    let ctx = unsafe {
        CertCreateCertificateContext(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            der.as_ptr(),
            der.len() as u32,
        )
    };
    if ctx.is_null() {
        let err = unsafe { GetLastError() };
        unsafe { CertCloseStore(store, 0) };
        return Err(format!("解析证书失败（错误码 {err}）"));
    }
    let src = CryptUiWizImportSrcInfo {
        dw_size: std::mem::size_of::<CryptUiWizImportSrcInfo>() as u32,
        dw_subject_choice: CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_CONTEXT,
        p_cert_context: ctx,
        dw_flags: 0,
        _pad: 0,
        pwsz_password: std::ptr::null(),
    };
    let ok = unsafe {
        CryptUIWizImport(
            CRYPTUI_WIZ_NO_UI | CRYPTUI_WIZ_IMPORT_TO_LOCALMACHINE,
            0,
            std::ptr::null(),
            &src,
            store,
        )
    };
    let err = unsafe { GetLastError() };
    unsafe {
        CertFreeCertificateContext(ctx);
        CertCloseStore(store, 0);
    }
    if ok == 0 {
        return Err(format!("安装本机根证书失败（错误码 {err}）"));
    }
    Ok(())
}

/// 删除本机 Root 里所有同主题证书（需管理员），返回删除数量。
pub fn cert_remove_local_machine_root(subject: &str) -> Result<usize, String> {
    let mut removed = 0usize;
    for _ in 0..4 {
        if !cert_exists_local_machine_root(subject).unwrap_or(false) {
            break;
        }
        #[cfg(windows)]
        {
            let out = certutil(&[
                std::ffi::OsStr::new("-delstore"),
                std::ffi::OsStr::new("Root"),
                std::ffi::OsStr::new(subject),
            ])?;
            if !out.status.success() {
                if !cert_exists_local_machine_root(subject).unwrap_or(false) {
                    break;
                }
                let msg = String::from_utf8_lossy(&out.stderr);
                return Err(format!(
                    "删除本机根证书失败（退出码 {}）: {}",
                    out.status.code().unwrap_or(-1),
                    msg.trim()
                ));
            }
            removed += 1;
        }
        #[cfg(not(windows))]
        {
            let _ = subject;
            break;
        }
    }
    if removed > 0 {
        crate::diag::note(
            "cert",
            format!("removed {removed} local-machine root ca(s) subject={subject}"),
        );
    }
    Ok(removed)
}

/// runas 提权的失败原因（UAC 取消单独区分，UI 可提示“已取消”）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunAsError {
    Cancelled,
    Failed(String),
}

#[link(name = "user32")]
extern "system" {
    fn FindWindowW(class: *const u16, title: *const u16) -> Hwnd;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn IsIconic(hwnd: Hwnd) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, attach: i32) -> i32;
    fn BringWindowToTop(hwnd: Hwnd) -> i32;
    fn SetWindowPos(
        hwnd: Hwnd,
        hwnd_insert_after: Hwnd,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    fn SendMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn LoadImageW(inst: Handle, name: *const u16, ty: u32, cx: i32, cy: i32, load: u32) -> Handle;
    fn IsWindowVisible(hwnd: Hwnd) -> i32;
    fn CreateIconFromResourceEx(
        presbits: *const u8,
        dwresSize: u32,
        fIcon: i32,
        dwver: u32,
        cxdesired: i32,
        cydesired: i32,
        flags: u32,
    ) -> Handle;
}

/// 转成以 NUL 结尾的 UTF-16
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn utf16_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

// ===================== 单实例 =====================

/// 抢占单实例互斥体;已存在返回 false。
/// Tauri 的 single-instance 插件只负责「转交命令行」,这里再拿一个命名互斥体做双保险
/// (调试/直接双击 exe 时插件不介入)。
pub fn acquire_single_instance(name: &str) -> bool {
    unsafe {
        let w = wide(name);
        let h = CreateMutexW(std::ptr::null_mut(), 1, w.as_ptr());
        if h == 0 {
            return true; // 创建失败:不阻断启动
        }
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

// ===================== 提权检测 =====================

/// 当前进程是否运行在 AppContainer（沙箱）里；证书注册表写入会被按容器虚拟化。
pub fn is_app_container() -> bool {
    const TOKEN_IS_APP_CONTAINER: u32 = 29;
    unsafe {
        let mut token: Handle = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut value: u32 = 0;
        let mut ret: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TOKEN_IS_APP_CONTAINER,
            &mut value as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
            &mut ret,
        );
        CloseHandle(token);
        ok != 0 && value != 0
    }
}

/// 当前进程是否以管理员权限运行(UIPI 会阻止普通窗口往高权限窗口拖放文件)
pub fn is_elevated() -> bool {
    unsafe {
        let mut token: Handle = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevated: u32 = 0;
        let mut ret: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TOKEN_ELEVATION,
            &mut elevated as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
            &mut ret,
        );
        CloseHandle(token);
        ok != 0 && elevated != 0
    }
}

// ===================== 进程枚举 =====================

#[derive(Debug, Clone)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: u32,
    pub exe_file: String,
}

/// 一次性枚举全部进程(pid / ppid / 名称)
pub fn snapshot_processes() -> Vec<ProcInfo> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return out;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                out.push(ProcInfo {
                    pid: entry.th32_process_id,
                    parent: entry.th32_parent_process_id,
                    exe_file: utf16_to_string(&entry.sz_exe_file),
                });
                entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

/// 进程名是否命中候选名单(大小写不敏感)
pub fn matches_any(exe: &str, names: &[&str]) -> bool {
    names
        .iter()
        .any(|n| !n.is_empty() && crate::config::eq_fold(exe, n))
}

/// 按进程名查 PID
pub fn find_process_id(names: &[&str]) -> Option<u32> {
    snapshot_processes()
        .into_iter()
        .find(|p| matches_any(&p.exe_file, names))
        .map(|p| p.pid)
}

/// 进程是否运行中
pub fn is_running(names: &[&str]) -> bool {
    snapshot_processes()
        .into_iter()
        .any(|p| matches_any(&p.exe_file, names))
}

/// 结束全部匹配进程并等待退出(最多约 8 秒),返回是否已全部退出
pub fn kill_processes(names: &[&str]) -> bool {
    let mut killed = false;
    unsafe {
        for p in snapshot_processes() {
            if !matches_any(&p.exe_file, names) {
                continue;
            }
            let h = OpenProcess(PROCESS_TERMINATE, 0, p.pid);
            if h != 0 {
                TerminateProcess(h, 1);
                CloseHandle(h);
                killed = true;
            }
        }
    }
    if !killed {
        return !is_running(names);
    }
    for _ in 0..40 {
        if !is_running(names) {
            return true;
        }
        sleep(Duration::from_millis(200));
    }
    !is_running(names)
}

/// 某进程的可执行文件完整路径
pub fn process_image_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..size as usize]);
        if s.is_empty() {
            return None;
        }
        Some(PathBuf::from(s))
    }
}

/// 运行中游戏进程所在目录(注册表探测不到时的兜底来源)
pub fn running_game_dir(names: &[&str]) -> Option<PathBuf> {
    let pid = find_process_id(names)?;
    let exe = process_image_path(pid)?;
    let dir = exe.parent()?.to_path_buf();
    if dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

// ===================== 进程退出等待(自更新辅助进程) =====================

/// 等待指定进程退出,返回是否在超时内退出。
/// 用 SYNCHRONIZE 权限打开句柄后 WaitForSingleObject:父进程一退出句柄即被
/// 内核置信号态,不轮询、不吃 CPU。打不开句柄(已退出/无权限)视为已退出。
pub fn wait_process_exit(pid: u32, timeout_ms: u32) -> bool {
    if pid == 0 {
        return true;
    }
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if h == 0 {
            return true;
        }
        // WaitForSingleObject:WAIT_OBJECT_0(0)= 已退出,WAIT_TIMEOUT(258)= 超时
        let rc = WaitForSingleObject(h, timeout_ms);
        CloseHandle(h);
        rc == 0
    }
}

/// ShellExecuteExW(runas) 的公共部分：成功返回进程句柄（可能为 0）。
fn shell_execute_runas_ex(
    exe: &Path,
    params: &str,
    cwd: Option<&Path>,
    show: i32,
) -> Result<Handle, RunAsError> {
    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
    const SEE_MASK_FLAG_NO_UI: u32 = 0x0000_0400;
    const ERROR_CANCELLED: u32 = 1223;

    #[cfg(target_pointer_width = "64")]
    debug_assert_eq!(std::mem::size_of::<ShellExecuteInfoW>(), 112);

    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let params = wide(params);
    let cwd_wide = cwd.map(|p| wide(&p.to_string_lossy()));
    let lp_directory = cwd_wide
        .as_ref()
        .map(|v| v.as_ptr())
        .unwrap_or(std::ptr::null());
    let mut info = ShellExecuteInfoW {
        cb_size: std::mem::size_of::<ShellExecuteInfoW>() as u32,
        f_mask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI,
        hwnd: 0,
        lp_verb: verb.as_ptr(),
        lp_file: file.as_ptr(),
        lp_parameters: params.as_ptr(),
        lp_directory,
        n_show: show,
        h_inst_app: 0,
        lp_id_list: std::ptr::null_mut(),
        lp_class: std::ptr::null(),
        h_key_class: 0,
        dw_hot_key: 0,
        h_icon: 0,
        h_process: 0,
    };
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_CANCELLED {
            return Err(RunAsError::Cancelled);
        }
        return Err(RunAsError::Failed(format!("提权启动失败，错误码 {err}")));
    }
    Ok(info.h_process)
}

fn shell_execute_runas(exe: &Path, params: &str) -> Result<Handle, RunAsError> {
    shell_execute_runas_ex(exe, params, None, 0)
}

/// 以管理员身份**可见地**启动普通 GUI 程序（如 Glyph 启动器），不等待。
/// `cwd` 设为启动器所在目录，避免它按当前目录找资源。
pub fn runas_launch(exe: &Path, cwd: Option<&Path>) -> Result<u32, RunAsError> {
    let h = shell_execute_runas_ex(exe, "", cwd, 1)?; // SW_SHOWNORMAL
    if h == 0 {
        return Ok(0);
    }
    let pid = unsafe { GetProcessId(h) };
    unsafe { CloseHandle(h) };
    Ok(pid)
}

/// 以管理员身份启动 `exe`（UAC）并等待其退出，返回退出码。
/// 用于 hosts 等需要提权的短命 helper；被拉起进程必须自行退出。
pub fn runas_wait(exe: &Path, params: &str) -> Result<i32, RunAsError> {
    const INFINITE: u32 = 0xFFFF_FFFF;
    let h = shell_execute_runas(exe, params)?;
    if h == 0 {
        return Ok(0);
    }
    unsafe {
        WaitForSingleObject(h, INFINITE);
        let mut code: u32 = 0;
        let got = GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        if got == 0 {
            return Err(RunAsError::Failed("无法读取提权进程退出码".to_string()));
        }
        Ok(code as i32)
    }
}

/// 以管理员身份启动常驻 helper（UAC），**不等待**，返回其 PID。
/// 句柄用完即关；进程继续运行，由 helper 自己监督父进程。
pub fn runas_spawn(exe: &Path, params: &str) -> Result<u32, RunAsError> {
    let h = shell_execute_runas(exe, params)?;
    if h == 0 {
        return Ok(0);
    }
    let pid = unsafe { GetProcessId(h) };
    unsafe { CloseHandle(h) };
    Ok(pid)
}

const WAIT_TIMEOUT: u32 = 258;

/// 进程是否仍存活（WaitForSingleObject(0) == WAIT_TIMEOUT）。
/// 打不开句柄按“已退出”处理：helper 宁可清理退出，也不留下失效的 hosts。
pub fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if h == 0 {
            return false;
        }
        let rc = WaitForSingleObject(h, 0);
        CloseHandle(h);
        rc == WAIT_TIMEOUT
    }
}

/// 目标文件是否已可独占写入(尝试以读写打开再关闭)。
/// 更新替换前用它判断旧 exe 是否还被占用,避免直接 rename 失败。
pub fn file_unlocked(path: &std::path::Path) -> bool {
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::PermissionDenied,
    }
}

// ===================== 工作集裁剪 =====================

/// 收到托盘后修剪本进程与 WebView2 子进程树的物理工作集。
/// 页面留在内存(私有提交不变),物理页按需换入,后台期 WorkingSet 大幅回落。
pub fn trim_working_sets() {
    const PROCESS_ALL_ACCESS: u32 = 0x001F_0FFF;
    let trim = |pid: u32| unsafe {
        let h = OpenProcess(PROCESS_ALL_ACCESS, 0, pid);
        if h == 0 {
            return;
        }
        // -1, -1 = EmptyWorkingSet(与 Go 版 SetProcessWorkingSetSize(h, ^0, ^0) 等价)
        SetProcessWorkingSetSize(h, usize::MAX, usize::MAX);
        CloseHandle(h);
    };
    trim(unsafe { GetCurrentProcessId() });
    for pid in descendant_webview_pids(unsafe { GetCurrentProcessId() }) {
        trim(pid);
    }
}

/// 隐藏 1.5s 后再修剪:等托盘动画与隐藏副作用落地,内存数字更接近稳态。
/// 对齐 mygo 版 `TrimWorkingSetSoon`(trim_windows.go:OnHide 调用)。
pub fn trim_working_sets_soon() {
    std::thread::Builder::new()
        .name("trovepal-trim".into())
        .spawn(|| {
            sleep(Duration::from_millis(1500));
            trim_working_sets();
        })
        .ok();
}

/// 给窗口设置三种尺寸图标(SMALL/BIG/SMALL2),任务栏与 Alt+Tab 用。
pub fn set_window_icons(hwnd: Hwnd, small: isize, big: isize) {
    for (kind, h) in [
        (ICON_SMALL, small),
        (ICON_BIG, if big != 0 { big } else { small }),
        (ICON_SMALL2, small),
    ] {
        if h != 0 {
            unsafe { SendMessageW(hwnd, WM_SETICON, kind, h) };
        }
    }
}

/// 从 ICO 字节里挑最接近目标尺寸的条目建 HICON(免落盘,窗口/任务栏图标用)。
pub fn hicon_from_ico_bytes(data: &[u8], target: i32) -> isize {
    if data.len() < 6 {
        return 0;
    }
    let count = u16::from_le_bytes([data[4], data[5]]) as usize;
    let mut best: Option<(u32, usize, usize)> = None; // (与目标的偏差, offset, size)
    for i in 0..count {
        let base = 6 + i * 16;
        if base + 16 > data.len() {
            break;
        }
        let w = if data[base] == 0 {
            256
        } else {
            data[base] as u32
        };
        let size = u32::from_le_bytes([
            data[base + 8],
            data[base + 9],
            data[base + 10],
            data[base + 11],
        ]) as usize;
        let off = u32::from_le_bytes([
            data[base + 12],
            data[base + 13],
            data[base + 14],
            data[base + 15],
        ]) as usize;
        if off + size > data.len() {
            continue;
        }
        let diff = (w as i32 - target).unsigned_abs();
        if best.map(|b| diff < b.0).unwrap_or(true) {
            best = Some((diff, off, size));
        }
    }
    let Some((_, off, size)) = best else { return 0 };
    unsafe {
        CreateIconFromResourceEx(
            data.as_ptr().add(off),
            size as u32,
            1, // fIcon
            0x0003_0000,
            target,
            target,
            0, // LR_DEFAULTCOLOR
        )
    }
}

/// 返回 root 进程树内所有 `msedgewebview2.exe` 的 PID(含间接子孙)
fn descendant_webview_pids(root: u32) -> Vec<u32> {
    use std::collections::HashMap;
    let all = snapshot_processes();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut exe_of: HashMap<u32, String> = HashMap::new();
    for p in all {
        children.entry(p.parent).or_default().push(p.pid);
        exe_of.insert(p.pid, p.exe_file);
    }
    let mut out = Vec::new();
    let mut seen = vec![root];
    let mut queue = vec![root];
    while let Some(cur) = queue.pop() {
        if let Some(kids) = children.get(&cur) {
            for &c in kids {
                if seen.contains(&c) {
                    continue;
                }
                seen.push(c);
                if let Some(name) = exe_of.get(&c) {
                    if crate::config::eq_fold(name, "msedgewebview2.exe") {
                        out.push(c);
                    }
                }
                queue.push(c);
            }
        }
    }
    out
}

// ===================== 窗口 =====================

/// 按窗口标题定位窗口句柄(单实例保证唯一)
pub fn find_window_by_title(title: &str) -> Hwnd {
    unsafe {
        let w = wide(title);
        FindWindowW(std::ptr::null(), w.as_ptr())
    }
}

/// 显示并置前窗口(最小化/隐藏都能恢复)
pub fn activate_window(hwnd: Hwnd) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }

        // 绕过 Windows 前台窗口锁：短暂附着前台线程输入 + TOPMOST/NOTOPMOST 置顶切换 + SetForegroundWindow
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let mut fg_pid: u32 = 0;
        let fg_tid = if fg != 0 {
            GetWindowThreadProcessId(fg, &mut fg_pid)
        } else {
            0
        };
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;

        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
        BringWindowToTop(hwnd);
        let ok = SetForegroundWindow(hwnd) != 0;

        if attached {
            AttachThreadInput(cur_tid, fg_tid, 0);
        }
        ok
    }
}

/// 第二个实例退出前释放前台激活权，让已运行的主实例可以置顶激活窗口。
pub fn allow_any_foreground() -> bool {
    unsafe { AllowSetForegroundWindow(ASFW_ANY) != 0 }
}

/// 窗口是否可见
pub fn window_visible(hwnd: Hwnd) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { IsWindowVisible(hwnd) != 0 }
}

/// 第二个实例仍持有前台权限时,授权首实例调用 SetForegroundWindow,
/// 避免 Windows 前台锁导致激活失败。
pub fn allow_foreground(hwnd: Hwnd) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return false;
        }
        AllowSetForegroundWindow(pid) != 0
    }
}

/// 直接给原生窗口设置 ICO 图标。
/// 有些 Windows 环境下任务栏会退化成通用文件图标,这里用 WM_SETICON + class icon 兜底。
pub fn apply_window_icon(hwnd: Hwnd, ico_path: &Path) {
    if hwnd == 0 || !ico_path.is_file() {
        return;
    }
    unsafe {
        let w = wide(&ico_path.to_string_lossy());
        let hicon = LoadImageW(0, w.as_ptr(), IMAGE_ICON, 0, 0, LR_LOADFROMFILE);
        if hicon == 0 {
            return;
        }
        for kind in [ICON_SMALL, ICON_BIG, ICON_SMALL2] {
            SendMessageW(hwnd, WM_SETICON, kind, hicon);
        }
        // SetClassLongPtrW 未在此处声明(少数机器上会与类样式冲突),只走 WM_SETICON
    }
}

// ===================== 注册表 =====================

/// 展开 `%VAR%`(注册表值偶含 %SystemDrive% 等)
pub fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '%' {
            if let Some(j) = bytes[i + 1..].iter().position(|&c| c == '%') {
                let name: String = bytes[i + 1..i + 1 + j].iter().collect();
                if let Ok(v) = std::env::var(&name) {
                    out.push_str(&v);
                    i = i + 1 + j + 1;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// 读卸载项里的字符串值：HKLM/HKCU × 64/32 四组依次尝试
/// （对齐 Avalonia 版 GetTrovePath.ScanRegistry；Glyph 的 32 位卸载项常见于 HKLM\Wow6432Node）。
#[cfg(windows)]
pub fn read_uninstall_value(subkey: &str, value: &str) -> Option<String> {
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let base = RegKey::predef(hive);
            if let Ok(key) = base.open_subkey_with_flags(subkey, KEY_READ | view) {
                if let Ok(v) = key.get_value::<String, _>(value) {
                    return Some(v);
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
pub fn read_uninstall_value(_subkey: &str, _value: &str) -> Option<String> {
    None
}

/// 枚举 HKLM 某个卸载根下的子键名(双视图)
#[cfg(windows)]
pub fn enum_uninstall_subkeys(root_path: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        if let Ok(key) = hklm.open_subkey_with_flags(root_path, KEY_READ | view) {
            for name in key.enum_keys().flatten() {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

#[cfg(not(windows))]
pub fn enum_uninstall_subkeys(_root_path: &str) -> Vec<String> {
    Vec::new()
}

/// 读 HKLM 某子键的字符串值(双视图)
pub fn read_hklm_string(path: &str, value: &str) -> String {
    read_uninstall_value(path, value).unwrap_or_default()
}

/// 读 HKCU 某子键的字符串值
#[cfg(windows)]
pub fn read_hkcu_string(path: &str, value: &str) -> String {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.open_subkey_with_flags(path, KEY_READ) {
        Ok(key) => key.get_value::<String, _>(value).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

#[cfg(not(windows))]
pub fn read_hkcu_string(_path: &str, _value: &str) -> String {
    String::new()
}

/// 读 HKCU 某子键的二进制值（如 `StartupApproved\Run`）
#[cfg(windows)]
pub fn read_hkcu_binary(path: &str, value: &str) -> Option<Vec<u8>> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu.open_subkey_with_flags(path, KEY_READ).ok()?;
    key.get_raw_value(value).ok().map(|v| v.bytes)
}

#[cfg(not(windows))]
pub fn read_hkcu_binary(_path: &str, _value: &str) -> Option<Vec<u8>> {
    None
}

/// 枚举 HKCU 某根下的子键名
#[cfg(windows)]
pub fn enum_hkcu_subkeys(root_path: &str) -> Vec<String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.open_subkey_with_flags(root_path, KEY_READ) {
        Ok(key) => key.enum_keys().flatten().collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(not(windows))]
pub fn enum_hkcu_subkeys(_root_path: &str) -> Vec<String> {
    Vec::new()
}

/// 写 HKCU 字符串值(自动建键)
#[cfg(windows)]
pub fn write_hkcu_string(path: &str, value: Option<&str>, data: &str) -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(path)?;
    match value {
        Some(name) => key.set_value(name, &data.to_string()),
        None => key.set_value("", &data.to_string()),
    }
}

#[cfg(not(windows))]
pub fn write_hkcu_string(_path: &str, _value: Option<&str>, _data: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "registry is only available on Windows",
    ))
}

// ===================== shell 打开 =====================

/// 用资源管理器打开目录
pub fn open_dir(dir: &Path) -> std::io::Result<()> {
    Command::new("explorer").arg(dir).spawn().map(|_| ())
}

/// 用资源管理器定位并选中文件
pub fn reveal_file(path: &Path) -> std::io::Result<()> {
    Command::new("explorer")
        .arg("/select,")
        .arg(path)
        .spawn()
        .map(|_| ())
}

/// 用默认程序打开文件(等同于双击)。
///
/// 优先走 `ShellExecuteExW("open")`：它和资源管理器双击完全同一条关联解析链，
/// 会按用户默认程序打开（.log 一般是记事本/Notepad--）。个别机器关联损坏时
/// ShellExecute 会失败，再用 `explorer.exe <file>` 兜底；两者都失败才返回错误。
pub fn open_with_default(path: &Path) -> std::io::Result<()> {
    match shell_execute_open(path) {
        Ok(()) => Ok(()),
        Err(e) => Command::new("explorer")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|_| e),
    }
}

/// ShellExecuteExW 的 open 分支：失败带真实 Win32 错误码，便于日志定位。
fn shell_execute_open(path: &Path) -> std::io::Result<()> {
    const SEE_MASK_FLAG_NO_UI: u32 = 0x0000_0400;
    let verb = wide("open");
    let file = wide(&path.to_string_lossy());
    let mut info = ShellExecuteInfoW {
        cb_size: std::mem::size_of::<ShellExecuteInfoW>() as u32,
        f_mask: SEE_MASK_FLAG_NO_UI,
        hwnd: 0,
        lp_verb: verb.as_ptr(),
        lp_file: file.as_ptr(),
        lp_parameters: std::ptr::null(),
        lp_directory: std::ptr::null(),
        n_show: 1, // SW_SHOWNORMAL
        h_inst_app: 0,
        lp_id_list: std::ptr::null_mut(),
        lp_class: std::ptr::null(),
        h_key_class: 0,
        dw_hot_key: 0,
        h_icon: 0,
        h_process: 0,
    };
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        return Err(std::io::Error::from_raw_os_error(err as i32));
    }
    if info.h_process != 0 {
        unsafe { CloseHandle(info.h_process) };
    }
    Ok(())
}

/// 用系统默认浏览器打开 http(s) 链接
/// 删除 HKCU 下的某个值(不存在视为成功)
#[cfg(windows)]
pub fn delete_hkcu_value(path: &str, name: &str) -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = match hkcu.open_subkey_with_flags(path, KEY_SET_VALUE) {
        Ok(k) => k,
        Err(_) => return Ok(()),
    };
    match key.delete_value(name) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(not(windows))]
pub fn delete_hkcu_value(_path: &str, _name: &str) -> std::io::Result<()> {
    Ok(())
}

/// 删除 HKCU 下的整个子键(键须无子键;不存在视为成功)
#[cfg(windows)]
pub fn delete_hkcu_key(path: &str) -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.delete_subkey(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(not(windows))]
pub fn delete_hkcu_key(_path: &str) -> std::io::Result<()> {
    Ok(())
}

pub fn open_url(url: &str) -> std::io::Result<()> {
    Command::new("rundll32")
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .spawn()
        .map(|_| ())
}
}

#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
mod stub {
    use std::path::{Path, PathBuf};

    pub type Hwnd = isize;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum RunAsError {
        Cancelled,
        Failed(String),
    }

    #[derive(Debug, Clone)]
    pub struct ProcInfo {
        pub pid: u32,
        pub parent: u32,
        pub exe_file: String,
    }

    pub fn cert_thumbprint(der: &[u8]) -> String {
        use sha1::{Digest, Sha1};
        let mut h = Sha1::new();
        h.update(der);
        h.finalize()
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<String>()
    }

    pub fn cert_thumb_installed_local_machine(_thumb: &str) -> bool {
        false
    }

    pub fn cert_exists_local_machine_root(_subject: &str) -> Result<bool, String> {
        Ok(false)
    }

    pub fn cert_install_local_machine_root(_der: &[u8]) -> Result<(), String> {
        Err("certificate installation is only supported on Windows".to_string())
    }

    pub fn cert_remove_local_machine_root(_subject: &str) -> Result<usize, String> {
        Ok(0)
    }

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn acquire_single_instance(_name: &str) -> bool {
        true
    }

    pub fn is_app_container() -> bool {
        false
    }

    pub fn is_elevated() -> bool {
        false
    }

    pub fn snapshot_processes() -> Vec<ProcInfo> {
        Vec::new()
    }

    pub fn matches_any(exe: &str, names: &[&str]) -> bool {
        let lower = exe.to_lowercase();
        names.iter().any(|n| lower == n.to_lowercase())
    }

    pub fn find_process_id(_names: &[&str]) -> Option<u32> {
        None
    }

    pub fn is_running(_names: &[&str]) -> bool {
        false
    }

    pub fn kill_processes(_names: &[&str]) -> bool {
        false
    }

    pub fn process_image_path(_pid: u32) -> Option<PathBuf> {
        None
    }

    pub fn running_game_dir(_names: &[&str]) -> Option<PathBuf> {
        None
    }

    pub fn wait_process_exit(_pid: u32, _timeout_ms: u32) -> bool {
        true
    }

    pub fn runas_launch(_exe: &Path, _cwd: Option<&Path>) -> Result<u32, RunAsError> {
        Err(RunAsError::Failed(
            "runas is only supported on Windows".to_string(),
        ))
    }

    pub fn runas_wait(_exe: &Path, _params: &str) -> Result<i32, RunAsError> {
        Err(RunAsError::Failed(
            "runas is only supported on Windows".to_string(),
        ))
    }

    pub fn runas_spawn(_exe: &Path, _params: &str) -> Result<u32, RunAsError> {
        Err(RunAsError::Failed(
            "runas is only supported on Windows".to_string(),
        ))
    }

    pub fn process_alive(_pid: u32) -> bool {
        false
    }

    pub fn file_unlocked(_path: &Path) -> bool {
        true
    }

    pub fn trim_working_sets() {}

    pub fn trim_working_sets_soon() {}

    pub fn set_window_icons(_hwnd: Hwnd, _small: isize, _big: isize) {}

    pub fn hicon_from_ico_bytes(_data: &[u8], _target: i32) -> isize {
        0
    }

    pub fn find_window_by_title(_title: &str) -> Hwnd {
        0
    }

    pub fn activate_window(_hwnd: Hwnd) -> bool {
        false
    }

    pub fn allow_any_foreground() -> bool {
        false
    }

    pub fn window_visible(_hwnd: Hwnd) -> bool {
        false
    }

    pub fn allow_foreground(_hwnd: Hwnd) -> bool {
        false
    }

    pub fn apply_window_icon(_hwnd: Hwnd, _ico_path: &Path) {}

    pub fn expand_env(s: &str) -> String {
        s.to_string()
    }

    pub fn read_uninstall_value(_subkey: &str, _value: &str) -> Option<String> {
        None
    }

    pub fn enum_uninstall_subkeys(_root_path: &str) -> Vec<String> {
        Vec::new()
    }

    pub fn read_hklm_string(_path: &str, _value: &str) -> String {
        String::new()
    }

    pub fn read_hkcu_string(_path: &str, _value: &str) -> String {
        String::new()
    }

    pub fn read_hkcu_binary(_path: &str, _value: &str) -> Option<Vec<u8>> {
        None
    }

    pub fn enum_hkcu_subkeys(_root_path: &str) -> Vec<String> {
        Vec::new()
    }

    pub fn write_hkcu_string(
        _path: &str,
        _value: Option<&str>,
        _data: &str,
    ) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "registry is only available on Windows",
        ))
    }

    pub fn open_dir(_dir: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "open_dir is only available on Windows",
        ))
    }

    pub fn reveal_file(_path: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "reveal_file is only available on Windows",
        ))
    }

    pub fn open_with_default(_path: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "open_with_default is only available on Windows",
        ))
    }

    pub fn delete_hkcu_value(_path: &str, _name: &str) -> std::io::Result<()> {
        Ok(())
    }

    pub fn delete_hkcu_key(_path: &str) -> std::io::Result<()> {
        Ok(())
    }

    pub fn open_url(_url: &str) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "open_url is only available on Windows",
        ))
    }
}

#[cfg(not(windows))]
pub use stub::*;
