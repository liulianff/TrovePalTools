//! 直升残留识别与清理的注册表级自检(默认忽略;会临时写 HKCU 注册表,
//! 全程备份/恢复既有状态,结束后现场还原)。
//!
//! ```text
//! cargo test -p trovepal-core --test live_residue -- --ignored --nocapture
//! ```
//!
//! 原理:测试进程的 exe 目录(target/debug/deps)里临时放一个假的
//! `TrovePalTools.exe`,再写一条 DisplayName 含 trovepal、InstallLocation
//! 指向该目录的卸载注册表条目 → detect_residue 应识别为「直升残留」;
//! cleanup_residue 应删掉注册表条目与旧卸载器文件,且不碰其它任何文件。

use trovepal_core::legacy_migrate;
use trovepal_core::native;

const RUN_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const LEGACY_RUN_VALUE: &str = "trovepal-tools";

#[test]
#[ignore = "会临时写 HKCU 注册表;用 `cargo test -p trovepal-core --test live_residue -- --ignored --nocapture` 显式运行"]
fn live_residue_detect_and_cleanup() {
    let dir = std::env::current_exe()
        .expect("current_exe")
        .parent()
        .expect("exe dir")
        .to_path_buf();
    let key = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\TrovePalToolsResidueE2E";

    // ---- 造现场(全部记住哪些是自建的,结束后还原) ----
    let fake_exe = dir.join("TrovePalTools.exe");
    let fake_exe_created = !fake_exe.exists();
    if fake_exe_created {
        std::fs::write(&fake_exe, b"residue-e2e-fake").expect("write fake legacy exe");
    }
    let fake_un = dir.join("uninstall.exe");
    let fake_un_created = !fake_un.exists();
    if fake_un_created {
        std::fs::write(&fake_un, b"residue-e2e-fake-uninstaller").expect("write fake uninstaller");
    }
    // 既有 Run 值先备份( cleanup 会删这个值,不能动用户的真实自启项)
    let run_backup = native::read_hkcu_string(RUN_PATH, LEGACY_RUN_VALUE);

    native::write_hkcu_string(key, Some("DisplayName"), "TrovePal Tools")
        .expect("write DisplayName");
    native::write_hkcu_string(key, Some("DisplayVersion"), "0.0.3").expect("write version");
    native::write_hkcu_string(key, Some("InstallLocation"), &dir.to_string_lossy())
        .expect("write InstallLocation");
    native::write_hkcu_string(
        key,
        Some("UninstallString"),
        &format!("\"{}\"", fake_un.display()),
    )
    .expect("write UninstallString");

    // ---- 识别 ----
    let res = legacy_migrate::detect_residue().expect("residue 应被识别");
    assert!(
        res.reg_keys
            .iter()
            .any(|k| k.ends_with("TrovePalToolsResidueE2E")),
        "应收集到测试注册表键,实际 {:?}",
        res.reg_keys
    );
    assert_eq!(res.version, "0.0.3");
    assert!(res.uninstaller.ends_with("uninstall.exe"));
    println!("识别到残留: dir={} keys={:?}", res.dir, res.reg_keys);

    // ---- 清理 ----
    legacy_migrate::cleanup_residue(&res).expect("清理应成功");
    assert!(
        native::read_hkcu_string(key, "DisplayName").is_empty(),
        "注册表条目应已删除"
    );
    if fake_un_created {
        assert!(!fake_un.exists(), "旧卸载器文件应已删除");
    }
    assert!(fake_exe.exists(), "程序本体(假 exe)绝不能被清理动作碰掉");

    // ---- 还原现场 ----
    let _ = native::delete_hkcu_key(key); // 防御:清理失败时也别把测试键留在用户注册表
    match run_backup {
        s if !s.is_empty() => {
            native::write_hkcu_string(RUN_PATH, Some(LEGACY_RUN_VALUE), &s).expect("restore Run")
        }
        _ => {
            let _ = native::delete_hkcu_value(RUN_PATH, LEGACY_RUN_VALUE);
        }
    }
    if fake_exe_created {
        let _ = std::fs::remove_file(&fake_exe);
    }
    println!("e2e 全绿:识别→清理→现场还原 完成");
}
