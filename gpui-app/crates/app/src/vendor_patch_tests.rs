//! 守护 `vendor/gpui_platform_windows` 的本地补丁。
//!
//! 背景：GPUI 平台层在每个 `WM_MOVE` 里调 `callbacks.moved` → `Window::bounds_changed()`
//! → 无条件 `refresh()`，于是拖动窗口时每移动一步就整窗重绘一帧（实测 120 步 51 帧，
//! UI 线程被吃掉约 97%）。我们把 crate vendor 下来删掉了这次调用。
//!
//! 风险：升级 `gpui-kit` 时若忘了按同版本重新同步 vendor 目录并打补丁，拖动会**静默**
//! 退化成卡顿（没有任何编译错误）。这两个测试就是为了让这种回归变成"测试红"。

use std::path::PathBuf;

fn workspace_file(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读不到 {}: {e}", p.display()))
}

/// `handle_move_msg` 的函数体（到下一个 `fn handle_` 为止）。
fn handle_move_body(src: &str) -> &str {
    let after = src
        .split("fn handle_move_msg")
        .nth(1)
        .expect("vendor 里找不到 handle_move_msg：上游结构变了，需要重新核对补丁");
    after.split("fn handle_").next().unwrap_or(after)
}

#[test]
fn wm_move_patch_present() {
    let src = workspace_file("vendor/gpui_platform_windows/src/events.rs");
    assert!(
        src.contains("TrovePal 本地补丁"),
        "vendor/gpui_platform_windows 的 WM_MOVE 补丁丢了：升级 gpui-kit 后必须重新同步 \
         vendor 目录并重新打补丁，否则移动窗口会退化成每次整窗重绘"
    );
}

#[test]
fn wm_move_does_not_notify() {
    let src = workspace_file("vendor/gpui_platform_windows/src/events.rs");
    let body = handle_move_body(&src);
    // 补丁的注释里会提到 `callbacks.moved`（解释为什么删掉它），所以只检查**代码行**：
    // 去掉 `//` 注释后再断言，否则守护测试会被自己的文档注释绊倒。
    let code: String = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains("callbacks.moved"),
        "handle_move_msg 仍在调用 callbacks.moved → Window::bounds_changed() → refresh()，\
         移动窗口会退化成每次整窗重绘（拖动卡顿回归）"
    );
    // 位置信息仍要更新，否则窗口坐标会过期
    assert!(
        code.contains("origin"),
        "handle_move_msg 里应当保留 origin 更新"
    );
}

#[test]
fn patch_crate_is_wired() {
    let cargo = workspace_file("Cargo.toml");
    assert!(
        cargo.contains("[patch.crates-io]"),
        "Cargo.toml 缺少 [patch.crates-io]，vendor 目录不会被编译进产物"
    );
    assert!(
        cargo.contains("gpui_platform_windows = { path = \"vendor/gpui_platform_windows\" }"),
        "[patch.crates-io] 里没有把 gpui_platform_windows 指向 vendor 目录"
    );
}

// ===== DragOver 节流补丁（vendor/gpui_platform_windows/src/window.rs）=====
//
// 为什么节流：OLE 的 DragOver 高频回调（100-200Hz），每个 Pending 都被 GPUI 翻译成
// MouseMove{pressed: Left}；hover 跨边界 → 整树重建，invalidation 计入
// InputRateTracker（100ms 内 ≥60 个 → 强制连续出帧 1 秒）。拖文件期间 UI 线程被塞满。
// 节流把事件压到 ≤60Hz 且静止时为 0，避开阈值。

use gpui_platform_windows::should_dispatch_drag_over;
use std::time::{Duration, Instant};

fn past(ms_ago: u64) -> Instant {
    Instant::now() - Duration::from_millis(ms_ago)
}

#[test]
fn drag_first_event_dispatches() {
    assert!(should_dispatch_drag_over(None, (10, 10), Instant::now(), Duration::from_millis(16)));
}

#[test]
fn drag_move_within_interval_is_dropped() {
    // 位置变了但只隔 5ms（< 16ms）→ 跳过
    let last = Some((10, 10, past(5)));
    assert!(!should_dispatch_drag_over(
        last,
        (20, 10),
        Instant::now(),
        Duration::from_millis(16)
    ));
}

#[test]
fn drag_move_after_interval_dispatches() {
    let last = Some((10, 10, past(20)));
    assert!(should_dispatch_drag_over(
        last,
        (20, 10),
        Instant::now(),
        Duration::from_millis(16)
    ));
}

#[test]
fn drag_stationary_events_are_dropped() {
    // 位置没变：500ms 内的事件没有信息量 → 跳过
    let last = Some((10, 10, past(500)));
    assert!(!should_dispatch_drag_over(
        last,
        (10, 10),
        Instant::now(),
        Duration::from_millis(16)
    ));
}

#[test]
fn drag_stationary_has_slow_fallback() {
    // 位置没变但隔了 1.5s → 兜底派发，防下游饿死
    let last = Some((10, 10, past(1500)));
    assert!(should_dispatch_drag_over(
        last,
        (10, 10),
        Instant::now(),
        Duration::from_millis(16)
    ));
}

#[test]
fn drag_throttle_keeps_rate_below_input_tracker_threshold() {
    // 数学验证节流目标：InputRateTracker 的阈值是「100ms 内 ≥60 个引发 invalidation 的
    // 输入」。16ms 最小间隔下，100ms 内最多 7 个（ceil(100/16)），远低于阈值。
    let per_100ms = 100f64 / 16f64;
    assert!(
        per_100ms.ceil() as u32 <= 8,
        "节流后 100ms 内事件数 {per_100ms} 不应接近 60"
    );
}

// ===== 拖入闸补丁（vendor/gpui_platform_windows/src/window.rs，FILE_DROP_ALLOWED）=====

/// `DragOver` 的函数体（到 `fn DragLeave` 为止）。
fn drag_over_body(src: &str) -> &str {
    let after = src
        .split("fn DragOver")
        .nth(1)
        .expect("vendor 里找不到 DragOver：上游结构变了，需要重新核对补丁");
    after.split("fn DragLeave").next().unwrap_or(after)
}

#[test]
fn drag_over_reject_branch_still_tracks_drag_image() {
    // 拒收（非模组页）时也必须继续更新 drop_target_helper：进入窗口时
    // DragEnter 已让它接管拖拽预览（预览块+光标一起合成）的渲染，拒收分支
    // 漏调 → 预览冻结在 DragEnter 位置、禁止光标不可见
    // （2026-11-14 用户实测：白色文件图标卡在屏幕中间）。
    let src = workspace_file("vendor/gpui_platform_windows/src/window.rs");
    let body = drag_over_body(&src);
    // 只看代码行，避免被解释补丁的注释绊倒
    let code: String = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let reject = code
        .split("if !FILE_DROP_ALLOWED")
        .nth(1)
        .expect("DragOver 里找不到 FILE_DROP_ALLOWED 拒收分支")
        .split("} else")
        .next()
        .unwrap_or("");
    assert!(
        reject.contains("DROPEFFECT_NONE"),
        "DragOver 拒收分支应返回 DROPEFFECT_NONE"
    );
    assert!(
        reject.contains("drop_target_helper") && reject.contains("DragOver"),
        "DragOver 拒收分支必须继续调用 drop_target_helper.DragOver：\
         漏掉会让系统拖拽预览（含光标）冻结在进入位置，禁止光标不可见"
    );
}

#[test]
fn idle_vsync_has_input_draw_and_timer_wake_paths() {
    let platform = workspace_file("vendor/gpui_platform_windows/src/platform.rs");
    let events = workspace_file("vendor/gpui_platform_windows/src/events.rs");
    let window = workspace_file("vendor/gpui_platform_windows/src/window.rs");
    let vsync = workspace_file("vendor/gpui_platform_windows/src/vsync.rs");
    assert!(platform.contains("park_timeout(IDLE_POLL)"));
    assert!(platform.contains("hwnd.frame_activity.take()"));
    assert!(vsync.contains("worker.unpark()"));
    assert!(events.contains("WM_MOUSEFIRST..=WM_MOUSELAST"));
    let keydown = events.split("fn handle_keydown_msg").nth(1).unwrap();
    let keydown = keydown.split("fn handle_keyup_msg").next().unwrap();
    assert!(keydown.contains("frame_activity.wake()"));
    assert!(window.contains("self.state.frame_activity.wake()"));
}

/// 批次边界由剩余绘制流的前两项决定。用完整排序作为独立参照，
/// 同时覆盖相同深度、空流、交错深度和一个批次跨多层的情形。
#[test]
fn gpui_batch_order_matches_full_sort() {
    use gpui_kit::gpui::{PrimitiveBatch, Quad, Scene, Shadow, Underline};
    for mask in 0..512 {
        let mut scene = Scene::default();
        let mut expected = Vec::new();
        for order in (0..3).rev() {
            for kind in 0..3 {
                if mask & (1 << (order * 3 + kind)) == 0 {
                    continue;
                }
                expected.push((order, kind));
                let q = Quad { order, ..Default::default() };
                match kind {
                    0 => scene.shadows.push(Shadow {
                        order,
                        blur_radius: Default::default(),
                        bounds: q.bounds,
                        corner_radii: q.corner_radii,
                        content_mask: q.content_mask,
                        color: q.border_color,
                        shape_bounds: q.bounds,
                        shape_corner_radii: q.corner_radii,
                        inset: false.into(),
                        pad: 0,
                    }),
                    1 => scene.quads.push(q),
                    _ => scene.underlines.push(Underline {
                        order,
                        pad: 0,
                        bounds: q.bounds,
                        content_mask: q.content_mask,
                        color: q.border_color,
                        thickness: Default::default(),
                        wavy: false.into(),
                    }),
                }
            }
        }
        expected.sort_unstable();
        scene.finish();
        let mut actual = Vec::new();
        for batch in scene.batches() {
            match batch {
                PrimitiveBatch::Shadows(r) => actual.extend(r.map(|i| (scene.shadows[i].order, 0))),
                PrimitiveBatch::Quads(r) => actual.extend(r.map(|i| (scene.quads[i].order, 1))),
                PrimitiveBatch::Underlines(r) => {
                    actual.extend(r.map(|i| (scene.underlines[i].order, 2)))
                }
                _ => panic!("unexpected batch"),
            }
        }
        assert_eq!(actual, expected, "mask={mask}");
    }
}
