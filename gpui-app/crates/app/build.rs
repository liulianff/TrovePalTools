// Windows 版 exe 资源嵌入：图标 + 版本信息（FileDescription/ProductName 等）。
// 没有这一步，任务管理器只能用文件名当进程名、资源管理器显示空白图标。
// 图标复用 Wails 线的 TrovePalTools/assets/app.ico（已拷入本 crate）。
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("app.ico");
    res.set("FileDescription", "TrovePal Tools");
    res.set("ProductName", "TrovePal Tools");
    res.set("OriginalFilename", "TrovePalTools.exe");
    if let Ok(v) = std::env::var("CARGO_PKG_VERSION") {
        res.set("FileVersion", &v);
        res.set("ProductVersion", &v);
    }
    // winresource 的 SDK 自动探测走注册表查询，在受限环境下会失败；
    // 兜底：按版本号降序扫 Windows Kits 标准安装位，选最新含 rc.exe 的目录。
    if let Some(dir) = find_sdk_rc_dir() {
        res.set_toolkit_path(dir.to_str().expect("sdk path is utf-8"));
    }
    res.compile().expect("compile windows resources");
}

/// RC_PATH 显式指定时直接用；否则扫标准安装位置找 rc.exe。
fn find_sdk_rc_dir() -> Option<PathBuf> {
    if let Some(rc) = std::env::var_os("RC_PATH") {
        if let Some(dir) = Path::new(&rc).parent() {
            return Some(dir.to_path_buf());
        }
    }
    let roots = [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ];
    for root in roots {
        let root = Path::new(root);
        let mut vers: Vec<PathBuf> = match fs::read_dir(root) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().starts_with("10."))
                        .unwrap_or(false)
                })
                .collect(),
            Err(_) => continue,
        };
        // 10.0.26100.0 这类纯数字段，逐段数值比较，降序 = 新版优先
        vers.sort_by(|a, b| {
            let key = |p: &PathBuf| -> Vec<u64> {
                p.file_name()
                    .map(|n| {
                        n.to_string_lossy()
                            .split('.')
                            .filter_map(|s| s.parse::<u64>().ok())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            key(b).cmp(&key(a))
        });
        for v in vers {
            let dir = v.join("x64");
            if dir.join("rc.exe").exists() {
                return Some(dir);
            }
        }
    }
    None
}
