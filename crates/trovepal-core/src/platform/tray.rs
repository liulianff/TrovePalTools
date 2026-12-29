//! 系统托盘与气泡通知。
//!
//! GPUI 没有托盘概念，这里用 Win32 自己起一个隐藏窗口 + 消息循环：
//! `Shell_NotifyIconW` 挂在那个隐藏窗口上，点击/菜单命令都转成 [`TrayEvent`]
//! 塞进队列，UI 的那条 400ms 时钟再去取——和 `service::Event` 同一个模式，
//! 这样托盘线程完全不需要碰 GPUI 的任何类型。
//!
//! 「显示主窗口」不靠保存 HWND：GPUI 的窗口句柄拿不到，改成按标题查
//! （`native::find_window_by_title`），隐藏/显示都用 `ShowWindow`。
//!
//! 注意 windows-sys 0.59 的 `HWND` 是 `*mut c_void`，而 `native.rs` 里为了
//! 少写 feature 用的是 `isize` 别名，两处转换都集中在这个文件里。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, EnumWindows, GetClassNameW, GetCursorPos,
    GetMessageW, GetWindowLongW, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, ShowWindow,
    TrackPopupMenu, TranslateMessage, UnregisterClassW, MSG, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_OVERLAPPED,
};

/// 主窗口标题，用于按标题找句柄。
pub const MAIN_WINDOW_TITLE: &str = "TrovePal Tools";

const WM_TRAY: u32 = 0x8000 + 1; // WM_APP + 1
const TRAY_UID: u32 = 1;

const MENU_SHOW: usize = 1001;
const MENU_SETTINGS: usize = 1002;
const MENU_CHECK: usize = 1003;
const MENU_QUIT: usize = 1004;

const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;

const TPM_RETURNCMD: u32 = 0x0100;
const TPM_NONOTIFY: u32 = 0x0080;
const TPM_RIGHTBUTTON: u32 = 0x0002;

const MF_STRING: u32 = 0x0000;
const MF_SEPARATOR: u32 = 0x0800;

const LR_DEFAULTCOLOR: u32 = 0x0000;

/// 托盘图标内嵌字节（与安装器同一个 ico）。
const TRAY_ICON: &[u8] = include_bytes!("../../assets/tray.ico");

/// 托盘菜单 / 点击产生的事件。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayEvent {
    /// 显示并激活主窗口
    Show,
    /// 显示主窗口并跳到设置页
    ShowSettings,
    /// 显示主窗口并检查更新
    CheckUpdate,
    /// 退出整个程序
    Quit,
    /// 点了气泡通知，跳到对应的页面
    BalloonClick(NotifyKind),
}

/// 气泡通知的来源，决定点击后跳哪个页（对齐 mygo 的通知 OnClick 跳页）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NotifyKind {
    #[default]
    None,
    /// 新汉化版本 → 主页
    Translation,
    /// 新软件版本 → 关于页
    App,
}

static NOTIFY_KIND: AtomicU8 = AtomicU8::new(0);

type WakeCallback = std::sync::Arc<dyn Fn() + Send + Sync>;

static QUEUE: Mutex<Vec<TrayEvent>> = Mutex::new(Vec::new());
static WAKE: Mutex<Option<WakeCallback>> = Mutex::new(None);
static TRAY_HWND: AtomicUsize = AtomicUsize::new(0);
/// GPUI 主窗口句柄缓存。GPUI 的窗口标题不一定等于配置里的 title，
/// `FindWindowW` 靠不住，所以按「本进程 + 非托盘隐藏窗口」枚举。
static MAIN_HWND: AtomicUsize = AtomicUsize::new(0);
const TRAY_CLASS: &str = "TrovePalTrayWindow";
const GWL_EXSTYLE: i32 = -20;

/// `NOTIFYICONDATAW` 里带指针，不能自动 Send；只在托盘线程与调用线程之间
/// 通过互斥锁传递，实际不会被并发使用。
struct NidCell(NOTIFYICONDATAW);
unsafe impl Send for NidCell {}
static NID: Mutex<Option<NidCell>> = Mutex::new(None);
static NOTIFY_MISSING_LOGGED: AtomicBool = AtomicBool::new(false);
static ICON_MODIFY_FAILED_LOGGED: AtomicBool = AtomicBool::new(false);
static WM_TASKBARCREATED: AtomicU32 = AtomicU32::new(0);

fn add_tray_icon() -> bool {
    let Ok(guard) = NID.lock() else {
        return false;
    };
    let Some(cell) = guard.as_ref() else {
        return false;
    };
    let nid = cell.0;
    drop(guard);
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 }
}

/// 注册托盘事件到达时的唤醒回调（在释放队列锁后触发）。
pub fn set_wake_callback(cb: WakeCallback) {
    if let Ok(mut w) = WAKE.lock() {
        *w = Some(cb);
    }
}

fn push(ev: TrayEvent) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push(ev);
    }
    let cb = WAKE.lock().ok().and_then(|w| w.clone());
    if let Some(cb) = cb {
        cb();
    }
}

/// 取走累积的托盘事件。
pub fn drain() -> Vec<TrayEvent> {
    QUEUE
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 从 ICO 里挑最接近 32×32 的条目，交给 `CreateIconFromResourceEx`。
fn load_icon() -> usize {
    let data = TRAY_ICON;
    if data.len() < 6 {
        return 0;
    }
    let count = u16::from_le_bytes([data[4], data[5]]) as usize;
    let mut best: Option<(u32, usize, usize)> = None; // (与 32 的偏差, offset, size)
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
        let diff = (w as i32 - 32).unsigned_abs();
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
            0,
            0,
            LR_DEFAULTCOLOR,
        ) as usize
    }
}

unsafe extern "system" fn enum_main(hwnd: HWND, lparam: LPARAM) -> i32 {
    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid != std::process::id() {
        return 1;
    }
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), 64) };
    if n > 0 {
        let cls = String::from_utf16_lossy(&buf[..n as usize]);
        if cls == TRAY_CLASS {
            return 1;
        }
    }
    // 跳过工具窗口（含各种 IME / 输入法辅助窗）
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    if ex & WS_EX_TOOLWINDOW != 0 {
        return 1;
    }
    let slots = unsafe { &mut *(lparam as *mut [usize; 3]) };
    let visible = unsafe { IsWindowVisible(hwnd) } != 0;
    let has_title = unsafe { GetWindowTextLengthW(hwnd) } > 0;
    // 最优：可见且有标题 → 直接停
    if visible && has_title {
        slots[0] = hwnd as usize;
        return 0;
    }
    if has_title && slots[1] == 0 {
        slots[1] = hwnd as usize;
    }
    if slots[2] == 0 {
        slots[2] = hwnd as usize;
    }
    1
}

/// 找主窗口：先看缓存，失效就按进程枚举。
fn main_hwnd() -> Option<HWND> {
    let cached = MAIN_HWND.load(Ordering::SeqCst);
    if cached != 0 && unsafe { IsWindow(cached as HWND) } != 0 {
        return Some(cached as HWND);
    }
    let mut slots: [usize; 3] = [0; 3];
    unsafe {
        EnumWindows(Some(enum_main), &mut slots as *mut [usize; 3] as LPARAM);
    }
    let out = if slots[0] != 0 {
        slots[0]
    } else if slots[1] != 0 {
        slots[1]
    } else {
        slots[2]
    };
    if out == 0 {
        None
    } else {
        MAIN_HWND.store(out, Ordering::SeqCst);
        Some(out as HWND)
    }
}

/// 按标题找主窗口并显示/激活它。
pub fn show_main_window() -> bool {
    let Some(hwnd) = main_hwnd() else {
        return false;
    };
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOW);
        }
        super::native::activate_window(hwnd as isize);
    }
    true
}

/// 隐藏主窗口（关窗 = 收到托盘）。
pub fn hide_main_window() -> bool {
    let Some(hwnd) = main_hwnd() else {
        return false;
    };
    unsafe { ShowWindow(hwnd, SW_HIDE) != 0 }
}

/// 主窗口当前是否可见。
pub fn main_window_visible() -> bool {
    match main_hwnd() {
        Some(h) => unsafe { IsWindowVisible(h) != 0 },
        None => false,
    }
}

/// 主窗口句柄（找不到返回 0）。给文件/文件夹对话框做 owner，避免弹到主窗后面。
pub fn main_window_handle() -> isize {
    main_hwnd().map(|h| h as isize).unwrap_or(0)
}

/// 弹一条托盘气泡通知。托盘未安装时静默失败。
pub fn notify(title: &str, body: &str) {
    let Ok(guard) = NID.lock() else { return };
    let Some(cell) = guard.as_ref() else {
        if !NOTIFY_MISSING_LOGGED.swap(true, Ordering::Relaxed) {
            crate::diag::debug("tray", "气泡通知跳过：托盘未安装");
        }
        return;
    };
    let mut nid = cell.0;
    nid.uFlags = NIF_INFO;
    let t = wide(title);
    let b = wide(body);
    let t_len = 64.min(t.len());
    nid.szInfoTitle[..t_len].copy_from_slice(&t[..t_len]);
    let b_len = 256.min(b.len());
    nid.szInfo[..b_len].copy_from_slice(&b[..b_len]);
    nid.dwInfoFlags = NIIF_INFO;
    unsafe {
        if Shell_NotifyIconW(NIM_MODIFY, &nid) == 0
            && !ICON_MODIFY_FAILED_LOGGED.swap(true, Ordering::Relaxed)
        {
            crate::diag::warn(
                "tray",
                format!(
                    "更新托盘通知失败 hwnd={:?} win32_error={}",
                    nid.hWnd,
                    GetLastError()
                ),
            );
        }
    }
}

/// 带点击跳页语义的气泡通知（对齐 mygo 的通知 OnClick 跳页）。
pub fn notify_for(kind: NotifyKind, title: &str, body: &str) {
    NOTIFY_KIND.store(
        match kind {
            NotifyKind::Translation => 1,
            NotifyKind::App => 2,
            NotifyKind::None => 0,
        },
        Ordering::SeqCst,
    );
    notify(title, body);
}

/// 更新托盘悬停提示（`应用名 - 当前状态`，语言切换后随状态刷新）。
pub fn set_tooltip(text: &str) {
    let Ok(guard) = NID.lock() else { return };
    let Some(cell) = guard.as_ref() else { return };
    let mut nid = cell.0;
    nid.uFlags = NIF_TIP;
    let t = wide(text);
    let t_len = 128.min(t.len());
    nid.szTip[..t_len].copy_from_slice(&t[..t_len]);
    unsafe {
        if Shell_NotifyIconW(NIM_MODIFY, &nid) == 0
            && !ICON_MODIFY_FAILED_LOGGED.swap(true, Ordering::Relaxed)
        {
            crate::diag::warn(
                "tray",
                format!(
                    "设置托盘提示失败 hwnd={:?} win32_error={}",
                    nid.hWnd,
                    GetLastError()
                ),
            );
        }
    }
}

/// 给主窗口/任务栏设置图标（从内嵌 app.ico 建，免落盘）。
pub fn set_main_window_icon(ico: &[u8]) {
    let Some(hwnd) = main_hwnd() else { return };
    let small = super::native::hicon_from_ico_bytes(ico, 32);
    let big = super::native::hicon_from_ico_bytes(ico, 256);
    if small != 0 {
        super::native::set_window_icons(hwnd as isize, small, big);
    } else {
        crate::diag::warn(
            "tray",
            format!(
                "设置主窗口图标失败 hwnd={:?} win32_error={}",
                hwnd,
                unsafe { GetLastError() }
            ),
        );
    }
}

/// 移除托盘图标并销毁隐藏窗口。
pub fn shutdown() {
    if let Ok(mut guard) = NID.lock() {
        if let Some(cell) = guard.as_ref() {
            unsafe {
                if Shell_NotifyIconW(NIM_DELETE, &cell.0) == 0 {
                    crate::diag::warn(
                        "tray",
                        format!(
                            "移除托盘图标失败 hwnd={:?} win32_error={}",
                            cell.0.hWnd,
                            GetLastError()
                        ),
                    );
                }
            }
        }
        *guard = None;
    }
    let hwnd = TRAY_HWND.swap(0, Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            if DestroyWindow(hwnd as HWND) == 0 {
                crate::diag::warn(
                    "tray",
                    format!(
                        "销毁托盘窗口失败 hwnd={hwnd:#x} win32_error={}",
                        GetLastError()
                    ),
                );
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let tb = WM_TASKBARCREATED.load(Ordering::SeqCst);
    if tb != 0 && msg == tb {
        if add_tray_icon() {
            NOTIFY_MISSING_LOGGED.store(false, Ordering::Relaxed);
            ICON_MODIFY_FAILED_LOGGED.store(false, Ordering::Relaxed);
        }
        return 0;
    }
    if msg == WM_TRAY {
        let mouse = (lparam as u32) & 0xFFFF;
        // 右键 / 上下文菜单：WM_RBUTTONUP(0x205) 与 WM_CONTEXTMENU(0x7B)
        if mouse == 0x0205 || mouse == 0x007B {
            unsafe { open_menu(hwnd) };
            return 0;
        }
        // 左键单击（对齐 mygo：单击即显示聚焦）；双击也归到这里
        if mouse == 0x0202 || mouse == 0x0203 {
            push(TrayEvent::Show);
            return 0;
        }
        // 气泡通知被点击：NIN_BALLOONUSERCLICK(0x406)
        if mouse == 0x0406 {
            let kind = match NOTIFY_KIND.load(Ordering::SeqCst) {
                1 => NotifyKind::Translation,
                2 => NotifyKind::App,
                _ => NotifyKind::None,
            };
            if kind != NotifyKind::None {
                push(TrayEvent::BalloonClick(kind));
            }
            return 0;
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn open_menu(hwnd: HWND) {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let show = wide(&super::i18n::t("tray.show"));
    let settings = wide(&super::i18n::t("tray.settings"));
    let check = wide(&super::i18n::t("tray.check"));
    let quit = wide(&super::i18n::t("tray.quit"));
    unsafe {
        AppendMenuW(menu, MF_STRING, MENU_SHOW, show.as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_SETTINGS, settings.as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_CHECK, check.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, MENU_QUIT, quit.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // 必须先抢前台，否则点菜单外面不会消失（Win32 的经典坑）
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        ) as usize;
        DestroyMenu(menu);
        match cmd {
            MENU_SHOW => push(TrayEvent::Show),
            MENU_SETTINGS => push(TrayEvent::ShowSettings),
            MENU_CHECK => push(TrayEvent::CheckUpdate),
            MENU_QUIT => push(TrayEvent::Quit),
            _ => {}
        }
    }
}

/// 安装托盘图标并起消息循环线程。重复调用无副作用。
pub fn install() -> bool {
    if TRAY_HWND.load(Ordering::SeqCst) != 0 {
        return true;
    }
    let (tx, rx) = std::sync::mpsc::channel::<usize>();
    std::thread::Builder::new()
        .name("trovepal-tray".into())
        .spawn(move || unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class_name = wide("TrovePalTrayWindow");
            let icon = load_icon();
            if icon == 0 {
                crate::diag::warn(
                    "tray",
                    format!("创建托盘图标失败 win32_error={}", GetLastError()),
                );
            }
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                // HICON 与 HWND 同型（*mut c_void），直接转
                hIcon: icon as HWND,
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            if RegisterClassW(&wc) == 0 {
                crate::diag::warn(
                    "tray",
                    format!("注册托盘窗口类失败 win32_error={}", GetLastError()),
                );
            }

            let title = wide(MAIN_WINDOW_TITLE);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                crate::diag::error(
                    "tray",
                    format!("创建托盘窗口失败 win32_error={}", GetLastError()),
                );
                let _ = tx.send(0);
                return;
            }
            TRAY_HWND.store(hwnd as usize, Ordering::SeqCst);
            let tb_msg = wide("TaskbarCreated");
            WM_TASKBARCREATED.store(RegisterWindowMessageW(tb_msg.as_ptr()), Ordering::SeqCst);

            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = icon as HWND;
            let tip = wide("TrovePal Tools");
            let tip_len = 128.min(tip.len());
            nid.szTip[..tip_len].copy_from_slice(&tip[..tip_len]);
            let added = Shell_NotifyIconW(NIM_ADD, &nid) != 0;
            NOTIFY_MISSING_LOGGED.store(false, Ordering::Relaxed);
            ICON_MODIFY_FAILED_LOGGED.store(false, Ordering::Relaxed);
            if let Ok(mut g) = NID.lock() {
                *g = Some(NidCell(nid));
            }
            if !added {
                let first_err = GetLastError();
                let hwnd_val = hwnd as usize;
                let _ = std::thread::Builder::new()
                    .name("trovepal-tray-retry".into())
                    .spawn(move || {
                        for _ in 0..10 {
                            std::thread::sleep(std::time::Duration::from_secs(1));
                            if TRAY_HWND.load(Ordering::SeqCst) == 0 {
                                return;
                            }
                            if add_tray_icon() {
                                NOTIFY_MISSING_LOGGED.store(false, Ordering::Relaxed);
                                ICON_MODIFY_FAILED_LOGGED.store(false, Ordering::Relaxed);
                                return;
                            }
                        }
                        crate::diag::error(
                            "tray",
                            format!(
                                "创建托盘图标失败（重试后仍失败） hwnd={hwnd_val:#x} initial_win32_error={first_err}"
                            ),
                        );
                    });
            }
            let _ = tx.send(hwnd as usize);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            UnregisterClassW(class_name.as_ptr(), hinst);
        })
        .map_err(|e| crate::diag::error("tray", format!("启动托盘线程失败 error={e}")))
        .ok();

    // 等窗口建好再返回，避免首次关窗时托盘还不存在
    rx.recv_timeout(std::time::Duration::from_millis(1500))
        .map(|h| h != 0)
        .unwrap_or(false)
}
