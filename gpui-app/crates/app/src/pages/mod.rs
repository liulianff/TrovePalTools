//! 页面模块：每个页面一个文件，都是 `AppShell` 的渲染方法。
//!
//! 主题一律以 `&Theme` 传入，避免在借用 `cx` 的同时又要可变借用它。

mod about;
pub(crate) mod catalog;
pub(crate) mod feedback;
mod home;
mod launch;
pub(crate) mod lang_parser;
pub(crate) mod mod_tools;
pub(crate) mod mods;
mod settings;
pub(crate) mod tools;

use gpui_kit::Div;
use gpui_kit::px;
use gpui_kit::{
    AnimationExt as _, IntoElement as _, ParentElement as _, Styled as _, div,
};
use trovepal_core::i18n;

/// 页面标题区（mygo pageHead）：标题 + 副标题。
/// refined：display 字族 21/650；prism：25/900 + 按页面换色的手绘波浪线。
/// `page` 取 "main"|"mods"|"settings"|"about"，决定波浪线颜色。
pub(crate) fn page_header(
    p: &crate::theme::Palette,
    title: String,
    subtitle: String,
    page: &str,
) -> Div {
    page_header_with_actions(p, title, subtitle, page, None)
}

pub(crate) use crate::shared_ui::page_header_with_actions;

/// 用系统文件管理器打开指定目录（Windows 下走 `explorer.exe`）。
pub(crate) fn open_dir_in_explorer(dir: &str) {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let normalized = trimmed.replace('/', "\\");
        let _ = std::process::Command::new("explorer.exe")
            .arg(&normalized)
            .spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = std::process::Command::new("xdg-open").arg(trimmed).spawn();
    }
}

/// 零拷贝取界面文案（命中时直接复用 `Arc<str>`，避免热路径每帧堆分配 `String`）。
pub(crate) fn t_shared(key: &str) -> gpui_kit::SharedString {
    gpui_kit::SharedString::from(i18n::t_arc(key))
}

/// 取文案；键不存在时回落到给定文本（`i18n::t` 缺键会原样返回键名）。
pub(crate) fn t_or(key: &str, fallback: &str) -> String {
    let v = i18n::t(key);
    if v == key {
        fallback.to_string()
    } else {
        v
    }
}

/// 页面顶层区块错峰上浮入场（web `.page>*` `page-item-in`：320ms 上浮 10px，
/// 延迟 0/32/64/96/128/160ms，第 7 块起共用 190ms）。
/// GPUI 动画无延迟档，用「总时长 + 闭包内分段」模拟；动画 id 含页面 key 与块序号，
/// 切页时换 id 自然重播，同页重渲染（动画已播完）时保持终态。
pub(crate) fn stagger(page: &'static str, idx: usize, el: impl gpui_kit::IntoElement) -> gpui_kit::AnyElement {
    stagger_inner(page, idx, el, || {})
}

// settled 是当前帧的布局信号，动画结束后的每帧都会触发。
fn stagger_inner(
    page: &'static str,
    idx: usize,
    el: impl gpui_kit::IntoElement,
    settled: impl Fn() + 'static,
) -> gpui_kit::AnyElement {
    const DUR: f32 = 320.;
    let delay: f32 = match idx {
        0 => 0.,
        1 => 32.,
        2 => 64.,
        3 => 96.,
        4 => 128.,
        5 => 160.,
        _ => 190.,
    };
    let total = (delay + DUR) as u64;
    // 无样式 div 包一层：动画闭包拿到 Div（Styled 可用），同时兼容 Stateful<Div> 等入参。
    // 这些块是页面滚动容器的直接子项：必须 flex_none，否则内容高于视口时
    // 会被 flex 压扁（表现为卡片内部列表最后一行被裁掉，而不是出现滚动）。
    let wrap = div().flex_none().child(el);
    // 界面动画关闭(web data-motion=off):直接静态入场
    if !crate::theme::motion_enabled() {
        settled();
        return wrap.into_any_element();
    }
    wrap.with_animation(
        gpui_kit::ElementId::NamedInteger(page.into(), idx as u64),
        gpui_kit::Animation::new(std::time::Duration::from_millis(total)),
        move |el, v| {
            let t = (((v * total as f32) - delay) / DUR).clamp(0., 1.);
            if t >= 1. {
                settled();
            }
            let e = gpui_kit::component::animation::ease_out_cubic(t);
            el.opacity(e).mt(px(10.) * (1. - e))
        },
    )
    .into_any_element()
}

/// 页面级滚动条覆盖层：常显细轨道，贴在滚动区右边缘。
///
/// 为什么常显（`Always`）而不是「滚动时才出现」：内容超出视口时，静止态完全没有
/// 提示，用户会以为下面没有内容了。主页在 1160×730 下曾经正好差 12px，
/// 表现为「最后一行被切掉一半」，看起来像布局坏了。
///
/// 宽度 14px 与页面右侧内边距（24/28px）错开，不会压住内容。
/// 轨道背景透明：默认 theme 给 track 的底色会在页面右边缘画出一条贯穿全高的
/// 色带，看起来像内容旁边多了一列（模组列表同理，见 mods/list.rs）。
pub(crate) fn page_scrollbar(
    handle: &gpui_kit::ScrollHandle,
    id: &'static str,
) -> gpui_kit::AnyElement {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(14.))
        .child(
            gpui_kit::base::Scrollbar::new(handle)
                .id(id)
                .axis(gpui_kit::base::ScrollbarAxis::Vertical)
                .mode(gpui_kit::base::ScrollbarMode::Always)
                .viewport_from_layout()
                .styles(|s| {
                    s.track(|t| t.bg(gpui_kit::transparent_black()))
                        .track_hover(|t| t.bg(gpui_kit::transparent_black()))
                        .track_active(|t| t.bg(gpui_kit::transparent_black()))
                }),
        )
        .into_any_element()
}
