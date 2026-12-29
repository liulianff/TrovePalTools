//! 设置页共用布局组件（桌面端 `pages/settings.rs` 与 `web-demo` 共用）。

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, rgb, AnyElement, Div, InteractiveElement as _, ParentElement as _, SharedString,
    Stateful, Styled as _,
};

use crate::theme::{AccentScheme, Palette};
use crate::widgets;

/// 设置页左侧竖向子导航单个条目。
pub(crate) fn sub_nav_item(
    p: &Palette,
    tab_id: &str,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let hover_bg = p.hover;
    let hover_ink = p.ink;
    div()
        .id(SharedString::from(format!("settings-nav-{tab_id}")))
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .rounded(p.radius_sm())
        .cursor_pointer()
        .text_size(px(12.5))
        .font_weight(if active { widgets::W600 } else { widgets::W400 })
        .text_color(if active { p.ink } else { p.ink2 })
        .when(active, |el| el.bg(p.accent_soft))
        .when(!active, |el| {
            el.hover(move |s| s.bg(hover_bg).text_color(hover_ink))
        })
        .child(label.into())
}

/// 设置页双栏主体：左侧固定 152px 竖向子导航 + 右侧内容区。
pub(crate) fn layout(p: &Palette, nav_items: Vec<AnyElement>, content: AnyElement) -> Div {
    let sub_nav = v_flex()
        .w(px(152.))
        .flex_none()
        .gap(px(2.))
        .pr(px(12.))
        .border_r_1()
        .border_color(p.line)
        .children(nav_items);
    h_flex()
        .w_full()
        .items_start()
        .gap(px(16.))
        .child(sub_nav)
        .child(v_flex().flex_1().min_w_0().gap(px(12.)).child(content))
}

/// 单个配色方案预设胶囊（带圆点色块）。
#[allow(dead_code)] // 供 gpui-app/web-demo 复用
pub(crate) fn scheme_chip(
    p: &Palette,
    scheme: AccentScheme,
    dark: bool,
    active: bool,
) -> Stateful<Div> {
    let hover_bg = p.hover;
    let hover_border = p.line2;
    let hover_ink = p.ink;
    div()
        .id(SharedString::from(format!("scheme-{}", scheme.as_str())))
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px(px(9.))
        .rounded(p.radius_sm())
        .border_1()
        .border_color(if active { p.accent } else { p.line })
        .bg(if active { p.accent_soft } else { p.bg })
        .text_size(px(11.5))
        .text_color(if active { p.accent_text } else { p.ink2 })
        .cursor_pointer()
        .hover(move |s| {
            if active {
                s
            } else {
                s.bg(hover_bg).border_color(hover_border).text_color(hover_ink)
            }
        })
        .child(div().size(px(10.)).rounded_full().bg(rgb(scheme.swatch(dark))))
        .child(scheme.label())
}
