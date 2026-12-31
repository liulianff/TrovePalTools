//! Single-threaded Win32 player. Window callbacks never call Iggy.
use super::{input, P, SCREEN};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    Media::*,
    System::{LibraryLoader::GetModuleHandleW, ProcessStatus::*, Threading::*},
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

const PLAY: usize = 1;
const STEP: usize = 2;
const RELOAD: usize = 3;
const CAPTURE: usize = 4;
const EXIT: usize = 5;
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 30); // Both pinned SWFs are 30 Hz.
thread_local! {
    static ACTION:Cell<usize>=const{Cell::new(0)};
    static FRAME:RefCell<Vec<u32>>=const{RefCell::new(Vec::new())};
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if input::handle(hwnd, msg, wp, lp) {
        return 0;
    }
    match msg {
        WM_GETMINMAXINFO => {
            // Allow a 2x 720p viewport on monitors whose work area is shorter.
            let info = &mut *(lp as *mut MINMAXINFO);
            info.ptMaxTrackSize.y = info.ptMaxTrackSize.y.max(1800);
        }
        WM_CLOSE => ACTION.set(EXIT),
        WM_COMMAND => ACTION.set(wp & 0xffff),
        WM_KEYDOWN if lp & (1 << 30) == 0 => {
            let id = match wp {
                32 => PLAY,
                39 => STEP,
                82 => RELOAD,
                83 => CAPTURE,
                27 => EXIT,
                _ => 0,
            };
            if id != 0 {
                ACTION.set(id)
            }
        }
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut area = RECT::default();
            GetClientRect(hwnd, &mut area);
            let (w, h) = (area.right, area.bottom);
            FRAME.with_borrow(|frame| {
                if frame.is_empty() || w <= 0 || h <= 0 {
                    return;
                }
                let (sw, sh) = SCREEN.with_borrow(|s| (s.w as i32, s.h as i32));
                let mut info = BITMAPINFO::default();
                info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                info.bmiHeader.biWidth = sw;
                info.bmiHeader.biHeight = -sh;
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                let (x, y, dw, dh) = input::viewport(w, h, sw, sh);
                let save = SaveDC(dc);
                ExcludeClipRect(dc, x, y, x + dw, y + dh);
                FillRect(dc, &area, GetStockObject(BLACK_BRUSH) as _);
                RestoreDC(dc, save);
                StretchDIBits(
                    dc,
                    x,
                    y,
                    dw,
                    dh,
                    0,
                    0,
                    sw,
                    sh,
                    frame.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            });
            EndPaint(hwnd, &ps);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

pub struct Window {
    hwnd: HWND,
    paused: bool,
    suspended: bool,
    seconds: u64,
    reloads: u32,
    start: Option<Instant>,
    total: u64,
    timer: bool,
}
impl Window {
    pub fn new() -> Self {
        unsafe {
            let seconds = std::env::args()
                .nth(3)
                .map(|s| s.parse().unwrap())
                .unwrap_or(0);
            let instance = GetModuleHandleW(null());
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let class = wide("TrovePal.IggyPreview");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                style: CS_HREDRAW | CS_VREDRAW,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&wc), 0);
            let menu = CreateMenu();
            for (id, label) in [
                (PLAY, "暂停 / 继续 (Space)"),
                (STEP, "单步 (→)"),
                (RELOAD, "重载 (R)"),
                (CAPTURE, "截图 (S)"),
                (EXIT, "退出 (Esc)"),
            ] {
                assert_ne!(AppendMenuW(menu, MF_STRING, id, wide(label).as_ptr()), 0);
            }
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 720,
            };
            AdjustWindowRect(&mut r, WS_OVERLAPPEDWINDOW, 1);
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                wide("TrovePal · Iggy").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                r.right - r.left,
                r.bottom - r.top,
                null_mut(),
                menu,
                instance,
                null(),
            );
            assert!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
            Self {
                hwnd,
                paused: false,
                suspended: false,
                seconds,
                reloads: 0,
                start: None,
                total: 0,
                timer: timeBeginPeriod(1) == 0,
            }
        }
    }
    unsafe fn present(&self) {
        if super::desktop() {
            return;
        }
        SCREEN.with_borrow(|s| {
            FRAME.with_borrow_mut(|frame| {
                frame.resize(s.pixels.len(), 0);
                for (out, [r, g, b]) in frame.iter_mut().zip(&s.pixels) {
                    *out = u32::from_le_bytes([*b, *g, *r, 0]);
                }
            })
        });
        InvalidateRect(self.hwnd, null(), 0);
        UpdateWindow(self.hwnd);
    }
    unsafe fn sample(&self) {
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        m.cb = std::mem::size_of_val(&m) as u32;
        let process = GetCurrentProcess();
        let mut handles = 0;
        assert_ne!(GetProcessMemoryInfo(process, (&raw mut m).cast(), m.cb), 0);
        assert_ne!(GetProcessHandleCount(process, &mut handles), 0);
        let elapsed = self.start.unwrap().elapsed().as_secs_f64();
        SCREEN.with_borrow(|s| {
            println!(
                "sample,{elapsed:.3},{},{},{},{},{handles},{},{},{},{},{},{}",
                self.total,
                self.reloads,
                m.WorkingSetSize,
                m.PrivateUsage,
                s.meshes.len(),
                s.textures.len(),
                s.bytes(),
                s.created,
                s.released,
                s.skipped
            )
        });
    }
    pub unsafe fn play(
        &mut self,
        scene: &str,
        api: &input::Api,
        player: P,
        mut invoke: impl FnMut(&str, &[super::Value]),
        mut scroll: impl FnMut(i16),
        mut advance: impl FnMut(),
    ) -> bool {
        input::reset(self.hwnd);
        let soak = self.seconds > 0;
        if self.start.is_none() {
            if !soak && !super::desktop() {
                if super::bridge::active() {
                    let width = GetSystemMetrics(SM_CXSCREEN);
                    let height = GetSystemMetrics(SM_CYSCREEN);
                    SetWindowPos(
                        self.hwnd,
                        null_mut(),
                        16,
                        48,
                        (width * 44 / 100).min(1040),
                        (height - 130).min(810),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.start = Some(Instant::now());
        }
        let start = self.start.unwrap();
        let mut next = Instant::now() + PERIOD;
        let mut report = Instant::now();
        let mut last_sample = Instant::now();
        let mut frames = 0u64;
        let mut costs = Vec::<u64>::new();
        let mut fps = 0.;
        self.present();
        self.sample();
        super::bridge::ready();
        super::bridge::publish();
        let mut title = true;
        let mut heartbeat = Instant::now();
        let mut routed = false;
        loop {
            let mut msg = MSG::default();
            while ACTION.get() == 0 && PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return false;
                }
                if msg.message == WM_KEYDOWN && input::routed() || msg.message == WM_SYSKEYDOWN {
                    TranslateMessage(&msg);
                }
                DispatchMessageW(&msg);
            }
            api.drain(player, &mut scroll);
            if super::desktop() && heartbeat.elapsed() >= Duration::from_secs(1) {
                println!("@pulse");
                heartbeat = Instant::now();
            }
            let mut action = ACTION.replace(0);
            if action == 0 && super::bridge::active() {
                action = super::bridge::poll(player, &mut invoke);
            }
            match action {
                EXIT => return false,
                RELOAD => {
                    self.reloads += 1;
                    return true;
                }
                8 | 9 => {
                    self.suspended = action == 8;
                    next = Instant::now() + PERIOD;
                }
                PLAY | 6 | 7 => {
                    self.paused = if action == PLAY {
                        !self.paused
                    } else {
                        action == 6
                    };
                    super::bridge::completed(action, "");
                    next = Instant::now() + PERIOD;
                    title = true;
                }
                STEP => {
                    self.paused = true;
                    title = true;
                }
                CAPTURE => {
                    let file = if super::desktop()
                        && std::env::args().nth(6).as_deref() == Some("isolated")
                    {
                        println!("@shot");
                        super::bridge::publish();
                        String::new()
                    } else {
                        capture(scene)
                    };
                    println!("capture {file}");
                    super::bridge::completed(action, &file);
                    SetWindowTextW(self.hwnd, wide(&format!("已保存 {file}")).as_ptr());
                }
                _ => {}
            }
            let blocked = !super::desktop()
                && !soak
                && (IsIconic(self.hwnd) != 0 || IsWindowVisible(self.hwnd) == 0);
            if !blocked
                && (action == STEP || (!self.paused && !self.suspended && Instant::now() >= next))
            {
                let before = Instant::now();
                super::bridge::frame();
                advance();
                self.present();
                super::bridge::publish();
                if soak {
                    costs.push(before.elapsed().as_micros() as u64);
                }
                self.total += 1;
                frames += 1;
                next += PERIOD;
                if next + PERIOD < Instant::now() {
                    next = Instant::now() + PERIOD;
                }
            }
            if action == STEP {
                super::bridge::completed(action, if blocked { "窗口已最小化" } else { "" });
            }
            if report.elapsed() >= Duration::from_secs(1) {
                fps = frames as f64 / report.elapsed().as_secs_f64();
                frames = 0;
                report = Instant::now();
                title = true;
            }
            if routed != input::routed() {
                routed = input::routed();
                title = true;
            }
            if title {
                let state = if self.paused {
                    "已暂停"
                } else {
                    "播放中"
                };
                SetWindowTextW(
                    self.hwnd,
                    wide(&format!(
                        "TrovePal · {scene}  |  {state}  |  {fps:.1} FPS  |  帧 {}  |  重载 {}  |  {}",
                        self.total, self.reloads, if routed {"SWF 输入 · Esc 退出输入"}else{"点击画面输入"}
                    ))
                    .as_ptr(),
                );
                title = false;
            }
            if last_sample.elapsed() >= Duration::from_secs(10) {
                self.sample();
                last_sample = Instant::now();
            }
            if soak {
                let done = start.elapsed().as_secs() >= self.seconds;
                if done
                    || (self.reloads < 50
                        && start.elapsed().as_secs_f64()
                            >= (self.reloads as f64 + 1.) * self.seconds as f64 / 51.)
                {
                    self.sample();
                    costs.sort_unstable();
                    if !costs.is_empty() {
                        println!(
                            "segment,{},frames,{},p95_us,{},max_us,{}",
                            self.reloads,
                            costs.len(),
                            costs[costs.len() * 95 / 100],
                            costs.last().unwrap()
                        );
                    }
                    if !done {
                        self.reloads += 1;
                    }
                    return !done;
                }
            }
            let timeout = if super::bridge::active() {
                if super::desktop() {
                    if self.suspended {
                        40
                    } else if self.paused || blocked {
                        2
                    } else {
                        // Keep polling commands, but do not sleep past the next tick.
                        next.saturating_duration_since(Instant::now())
                            .as_micros()
                            .div_ceil(1000)
                            .min(2) as u32
                    }
                } else {
                    8
                }
            } else if blocked || self.paused {
                250
            } else {
                next.saturating_duration_since(Instant::now())
                    .as_micros()
                    .div_ceil(1000)
                    .min(34) as u32
            };
            MsgWaitForMultipleObjectsEx(0, null(), timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
            if self.timer {
                timeEndPeriod(1);
            }
        }
    }
}

// Bottom-up 24-bit BMP, with 4-byte aligned rows. No game data is modified.
fn capture(scene: &str) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let file = format!("{scene}-{stamp}.bmp");
    SCREEN.with_borrow(|s| {
        let stride = (s.w * 3 + 3) & !3;
        let len = 54 + stride * s.h;
        let mut bmp = vec![0u8; len];
        bmp[..2].copy_from_slice(b"BM");
        for (off, n) in [
            (2, len),
            (10, 54),
            (14, 40),
            (18, s.w),
            (22, s.h),
            (26, 1 + (24 << 16)),
        ] {
            bmp[off..off + 4].copy_from_slice(&(n as u32).to_le_bytes());
        }
        for (src, dst) in s.pixels.chunks(s.w).rev().zip(bmp[54..].chunks_mut(stride)) {
            for ([r, g, b], out) in src.iter().zip(dst.chunks_exact_mut(3)) {
                out.copy_from_slice(&[*b, *g, *r]);
            }
        }
        std::fs::write(&file, bmp).unwrap();
    });
    file
}
