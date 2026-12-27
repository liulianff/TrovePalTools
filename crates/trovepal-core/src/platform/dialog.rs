//! 原生文件选择框（comdlg32，零依赖）。
//!
//! 对齐 mygo `internal/app/dialog_windows.go`：GetOpenFileNameW 要求 STA COM，
//! 必须挪到专用线程并 `CoInitializeEx(APARTMENTTHREADED)`，否则部分 shell 扩展
//! 会挂起或失败。UI 层把它当阻塞调用放进后台任务即可。

#[cfg(windows)]
mod win {
use std::ffi::c_void;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Shell::{
    FileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

/// COINIT_APARTMENTTHREADED = 0x2
const COINIT_STA: u32 = COINIT_APARTMENTTHREADED as u32;

/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`：用户在对话框里点了取消
const HR_CANCELLED: u32 = 0x8007_04C7;

/// `IFileOpenDialog` 的 IID（shobjidl_core.h）
const IID_IFILEOPENDIALOG: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);

// IFileOpenDialog 的 vtable 槽位（IUnknown 3 个 + IModalWindow::Show +
// IFileDialog 23 个 + IFileOpenDialog 2 个）。这里不整表声明函数指针，
// 只按槽位取用到的几个，避免抄写几十个未用签名。
const SLOT_RELEASE: usize = 2;
const SLOT_SHOW: usize = 3;
const SLOT_SET_OPTIONS: usize = 9;
const SLOT_SET_TITLE: usize = 17;
const SLOT_GET_RESULT: usize = 20;

// IShellItem：IUnknown 3 个 + BindToHandler + GetParent + GetDisplayName
const SLOT_ITEM_RELEASE: usize = 2;
const SLOT_ITEM_GET_DISPLAY_NAME: usize = 5;

type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
type ShowFn = unsafe extern "system" fn(*mut c_void, HWND) -> i32;
type SetOptionsFn = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type SetTitleFn = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
type GetResultFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
type GetDisplayNameFn = unsafe extern "system" fn(*mut c_void, i32, *mut *mut u16) -> i32;

/// 从 COM 对象的 vtable 取指定槽位的函数指针。
unsafe fn vtable_fn<T: Copy>(this: *mut c_void, slot: usize) -> T {
    let vtbl = *(this as *mut *const usize);
    let addr = *vtbl.add(slot);
    std::mem::transmute_copy(&addr)
}

/// 弹出「打开文件」对话框。用户取消返回 `Ok(None)`，出错返回 `Err`。
///
/// `filter_pairs` 是 (显示名, 模式) 对，如
/// `("字体文件", "*.ttf;*.otf")`。
pub fn open_file(title: &str, filter_pairs: &[(&str, &str)]) -> Result<Option<String>, String> {
    // 过滤器含内嵌 NUL 分隔符，末尾再补一个 NUL（双 NUL 结尾）
    let mut filter: Vec<u16> = Vec::new();
    for (name, pat) in filter_pairs {
        let mut seg = format!("{name}\x00{pat}\x00")
            .encode_utf16()
            .collect::<Vec<_>>();
        filter.append(&mut seg);
    }
    filter.push(0);
    let title_w = wide(title);
    let mut buf = vec![0u16; 1024];

    let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_STA) };
    if hr != 0 && hr != 1 {
        // 既非 S_OK 也非 S_FALSE（如 RPC_E_CHANGED_MODE）：无法保证 STA
        return Err(format!("COM 初始化失败(0x{hr:x})"));
    }
    let result = unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = std::ptr::null_mut();
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = title_w.as_ptr();
        ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST;
        let ok = GetOpenFileNameW(&mut ofn);
        if ok == 0 {
            let ec = CommDlgExtendedError();
            if ec != 0 {
                Err(format!("打开文件对话框失败(代码 {ec})"))
            } else {
                Ok(None) // 用户取消
            }
        } else {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
            Ok(Some(String::from_utf16_lossy(&buf[..end])))
        }
    };
    unsafe { CoUninitialize() };
    result
}

/// 弹出「选择文件夹」对话框。用户取消返回 `Ok(None)`，出错返回 `Err`。
///
/// `owner` 为主窗口句柄（0 = 无 owner），避免对话框开到主窗后面。
/// 用 Vista+ 的 `IFileOpenDialog` + `FOS_PICKFOLDERS`（与资源管理器「选择
/// 文件夹」同一个现代对话框，支持搜索/地址栏/新建文件夹）；同样要求 STA COM，
/// UI 层当阻塞调用放后台任务跑。
pub fn pick_folder(title: &str, owner: isize) -> Result<Option<String>, String> {
    let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_STA) };
    if hr != 0 && hr != 1 {
        return Err(format!("COM 初始化失败(0x{hr:x})"));
    }
    let result = unsafe { pick_folder_inner(title, owner) };
    unsafe { CoUninitialize() };
    result
}

unsafe fn pick_folder_inner(title: &str, owner: isize) -> Result<Option<String>, String> {
    let title_w = wide(title);
    let mut dlg: *mut c_void = std::ptr::null_mut();
    let hr = CoCreateInstance(
        &FileOpenDialog,
        std::ptr::null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_IFILEOPENDIALOG,
        &mut dlg,
    );
    if hr < 0 || dlg.is_null() {
        return Err(format!("创建文件夹选择框失败(0x{hr:x})"));
    }
    let release: ReleaseFn = vtable_fn(dlg, SLOT_RELEASE);
    let set_options: SetOptionsFn = vtable_fn(dlg, SLOT_SET_OPTIONS);
    let set_title: SetTitleFn = vtable_fn(dlg, SLOT_SET_TITLE);
    let show: ShowFn = vtable_fn(dlg, SLOT_SHOW);
    let get_result: GetResultFn = vtable_fn(dlg, SLOT_GET_RESULT);

    set_options(
        dlg,
        FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
    );
    set_title(dlg, title_w.as_ptr());
    let hr = show(dlg, owner as HWND);
    if hr < 0 {
        release(dlg);
        if hr as u32 == HR_CANCELLED {
            return Ok(None); // 用户取消
        }
        return Err(format!("文件夹选择框打开失败(0x{:x})", hr as u32));
    }

    let mut item: *mut c_void = std::ptr::null_mut();
    let hr = get_result(dlg, &mut item);
    release(dlg);
    if hr < 0 || item.is_null() {
        return Err(format!("读取所选文件夹失败(0x{hr:x})"));
    }
    let release_item: ReleaseFn = vtable_fn(item, SLOT_ITEM_RELEASE);
    let get_display_name: GetDisplayNameFn = vtable_fn(item, SLOT_ITEM_GET_DISPLAY_NAME);
    let mut name: *mut u16 = std::ptr::null_mut();
    let hr = get_display_name(item, SIGDN_FILESYSPATH, &mut name);
    release_item(item);
    if hr < 0 || name.is_null() {
        return Err(format!("读取文件夹路径失败(0x{hr:x})"));
    }
    let len = (0..).take_while(|&i| *name.add(i) != 0).count();
    let path = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
    CoTaskMemFree(name as *const c_void);
    Ok(Some(path))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
}

#[cfg(windows)]
pub use win::{open_file, pick_folder};

#[cfg(not(windows))]
pub fn open_file(_title: &str, _filter_pairs: &[(&str, &str)]) -> Result<Option<String>, String> {
    Err("native file dialog is only supported on Windows".to_string())
}

#[cfg(not(windows))]
pub fn pick_folder(_title: &str, _owner: isize) -> Result<Option<String>, String> {
    Err("native folder picker is only supported on Windows".to_string())
}
