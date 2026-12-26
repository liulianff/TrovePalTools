//! 弹窗与浮层的视觉基础。
//!
//! 对齐 mygo `internal/view/overlays.go` 的 `modal()/dialogIcon/Title/Text`：
//! refined = 圆角 10 + 1px Line2 + 柔和投影；prism = 圆角 20 + 2px Line2 + 8px 硬阴影。
//! 进场 = 遮罩 200ms 淡入 + 面板 320ms 上移 14px（缩放 .97 因无 transform 略去）。
//!
//! 两个必须遵守的细节：
//! 1. `.absolute()` 不会自动贴父容器左上角，必须显式 `top/left`；
//! 2. 面板要 `.occlude()`，否则点击会穿透到下面的页面；
//! 3. 遮罩也要 `.occlude()`（见 `scrim`）——GPUI 只在「上层有 BlockMouse 命中区」
//!    时才不给下层派发鼠标事件，面板只挡自己那一块，遮罩外的背景（点击/滚轮/
//!    hover/cursor）全都还会落到下面的页面。遮罩自身的 `on_click`（点外关闭）
//!    不受影响，遮挡只作用于其下层。

use std::time::Duration;

use gpui_kit::component::Theme;
use gpui_kit::{
    div, px, Animation, AnimationExt as _, AnyElement, Context, Div, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
};

/// 弹窗强调色，对应 mygo 的 `tone` 字符串（ruby/amber/sky/ok/brand）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Info,
    Warn,
    Danger,
    Success,
    Accent,
}

impl Tone {
    /// 图标块与图标的 (底色, 图标色)，对齐 mygo `dialogIcon` 的两种皮肤取色。
    pub(crate) fn block_colors(
        self,
        p: &crate::theme::Palette,
    ) -> (gpui_kit::Hsla, gpui_kit::Hsla) {
        if p.is_prism() {
            return match self {
                Tone::Info => (p.tint_sky, p.ink_sky),
                Tone::Warn => (p.tint_sun, p.ink_sun),
                Tone::Danger => (p.tint_coral, p.ink_coral),
                Tone::Success => (p.tint_mint, p.ink_mint),
                Tone::Accent => (p.tint_purple, p.ink_purple),
            };
        }
        match self {
            Tone::Info => (p.sky.opacity(0.10), p.sky),
            Tone::Warn => (p.warn.opacity(0.10), p.warn),
            Tone::Danger => (p.bad.opacity(0.10), p.bad),
            Tone::Success => (p.good.opacity(0.10), p.good),
            // refined 的默认（brand）图标块：Panel2 底 + Ink 图标
            Tone::Accent => (p.panel2, p.ink),
        }
    }

    /// toast 类型条/色块用色（mygo toastOK/Err/Warn/Info）。
    pub(crate) fn toast_color(self, p: &crate::theme::Palette) -> gpui_kit::Hsla {
        match self {
            Tone::Info => p.sky,
            Tone::Warn => p.warn,
            Tone::Danger => p.bad,
            Tone::Success => p.good,
            Tone::Accent => p.accent,
        }
    }
}

/// 遮罩层：铺满窗口、压暗背景，并阻断下层命中（点击/滚轮/hover 不再穿透）。
pub(crate) fn scrim(theme: &Theme) -> Div {
    let p = crate::theme::palette(
        crate::theme::active_skin(),
        theme.mode == gpui_kit::component::ThemeMode::Dark,
    );
    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(p.scrim)
        .occlude()
}

/// 面板：圆角卡片 + 边框，阻断下层命中。
pub(crate) fn panel(theme: &Theme, width: f32) -> Div {
    let p = crate::theme::palette(
        crate::theme::active_skin(),
        theme.mode == gpui_kit::component::ThemeMode::Dark,
    );
    let mut panel = div()
        .w(px(width))
        .flex()
        .flex_col()
        .gap_3()
        .py(px(16.))
        .px(px(18.))
        .rounded(px(if p.is_prism() { 20. } else { 10. }))
        .bg(p.panel);
    if p.is_prism() {
        panel = panel
            .border_2()
            .border_color(p.line2)
            .shadow(vec![gpui_kit::BoxShadow {
                color: p.shadow,
                offset: gpui_kit::point(px(8.), px(8.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: false,
            }]);
    } else {
        panel = panel
            .border_1()
            .border_color(p.line2)
            .shadow(vec![gpui_kit::BoxShadow {
                color: p.shadow,
                offset: gpui_kit::point(px(0.), px(18.)),
                blur_radius: px(44.),
                spread_radius: px(-26.),
                inset: false,
            }]);
    }
    panel.occlude()
}

/// 标题行：图标块 + 标题（mygo dialogIcon + dialogTitle）。
pub(crate) fn head(theme: &Theme, icon: gpui_kit::component::IconName, tone: Tone) -> Div {
    let p = crate::theme::palette(
        crate::theme::active_skin(),
        theme.mode == gpui_kit::component::ThemeMode::Dark,
    );
    let (bg, fg) = tone.block_colors(&p);
    let prism = p.is_prism();
    let mut block = div()
        .size(px(if prism { 40. } else { 38. }))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .flex_none();
    if prism {
        block = block.rounded(px(12.)).border_2().border_color(p.line2);
    } else {
        block = block.rounded(px(9.)).border_1().border_color(p.line);
    }
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(block.child(crate::widgets::icon(icon_name(icon), !prism, 21.).text_color(fg)))
}

/// gpui-kit IconName → 移植图标名（弹窗头还挂在 IconName 上，逐个映射）。
fn icon_name(icon: gpui_kit::component::IconName) -> &'static str {
    use gpui_kit::component::IconName::*;
    match icon {
        Close => "close",
        TriangleAlert => "warn",
        Info => "info",
        CircleCheck => "checkCircle",
        Inspector => "alert",
        Loader => "spinner",
        ArrowDown => "download",
        ArrowUp => "upload",
        RefreshCw => "refresh",
        BookOpen => "mods",
        Settings => "gear",
        Inbox => "box",
        CaseSensitive => "type",
        Ban => "close",
        Ellipsis => "arrowRight",
        Copy => "box",
        ExternalLink => "external",
        Minus => "minimize",
        Square => "maximize",
        Maximize => "maximize",
        Star | StarFill => "spark",
        _ => "info",
    }
}

/// 标题文字（mygo dialogTitle：15/650；prism 16/900）。
pub(crate) fn title(theme: &Theme, text: impl Into<gpui_kit::SharedString>) -> Div {
    let p = crate::theme::palette(
        crate::theme::active_skin(),
        theme.mode == gpui_kit::component::ThemeMode::Dark,
    );
    div()
        .text_size(px(if p.is_prism() { 16. } else { 15. }))
        .font_weight(if p.is_prism() {
            crate::widgets::W900
        } else {
            crate::widgets::W650
        })
        .text_color(p.ink)
        .child(text.into())
}

/// 正文行，支持多行自动换行（mygo dialogText：12.5 Ink2；prism 13/600）。
pub(crate) fn line(theme: &Theme, text: impl Into<gpui_kit::SharedString>) -> Div {
    let p = crate::theme::palette(
        crate::theme::active_skin(),
        theme.mode == gpui_kit::component::ThemeMode::Dark,
    );
    div()
        .text_size(px(if p.is_prism() { 13. } else { 12.5 }))
        .font_weight(if p.is_prism() {
            crate::widgets::W600
        } else {
            crate::widgets::W400
        })
        .text_color(p.ink2)
        .child(text.into())
}

/// 底部按钮行（右对齐）。
pub(crate) fn footer() -> Div {
    div()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(7.))
        .pt(px(14.))
}

/// 把面板包进遮罩并加进场动画（遮罩 200ms 淡入 + 面板 320ms 上移 14px）。
///
/// `id` 用静态串，保证同一弹窗重复打开时动画 key 稳定。
pub(crate) fn mount(id: &'static str, theme: &Theme, panel: Div) -> AnyElement {
    // 界面动画关闭时用 1ms 瞬时动画(类型统一,等效静态)
    let motion = crate::theme::motion_enabled();
    let scrim_dur = if motion { 200 } else { 1 };
    let panel_dur = if motion { 320 } else { 1 };
    scrim(theme)
        .with_animation(
            format!("{id}-scrim"),
            Animation::new(Duration::from_millis(scrim_dur)),
            move |el, d| if motion { el.opacity(d) } else { el },
        )
        .child(panel.with_animation(
            format!("{id}-panel"),
            Animation::new(Duration::from_millis(panel_dur)),
            move |el, d| {
                if motion {
                    el.mt(px(14.) * (1. - d)).opacity(d)
                } else {
                    el
                }
            },
        ))
        .into_any_element()
}

/// 同 [`mount`],但遮罩可点击——点面板外(遮罩)执行 `close` 取消,
/// 对齐 web scrim 的 `onClick`(面板自身有 `.occlude()`,点击不会穿透误触)。
pub(crate) fn mount_closable<T: 'static>(
    id: &'static str,
    theme: &Theme,
    panel: Div,
    cx: &mut Context<T>,
    close: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> AnyElement {
    // 界面动画关闭时用 1ms 瞬时动画(类型统一,等效静态)
    let motion = crate::theme::motion_enabled();
    let scrim_dur = if motion { 200 } else { 1 };
    let panel_dur = if motion { 320 } else { 1 };
    scrim(theme)
        .id(SharedString::from(format!("{id}-scrim")))
        .on_click(cx.listener(move |this, _, _, cx| close(this, cx)))
        .with_animation(
            format!("{id}-scrim"),
            Animation::new(Duration::from_millis(scrim_dur)),
            move |el, d| if motion { el.opacity(d) } else { el },
        )
        .child(panel.with_animation(
            format!("{id}-panel"),
            Animation::new(Duration::from_millis(panel_dur)),
            move |el, d| {
                if motion {
                    el.mt(px(14.) * (1. - d)).opacity(d)
                } else {
                    el
                }
            },
        ))
        .into_any_element()
}
