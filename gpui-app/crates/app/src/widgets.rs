//! 皮肤感知组件库：逐值复刻 mygo `internal/view/widgets.go`。
//!
//! 按皮肤出两套外观（refined = 1px 细线扁平；prism = 2px 描边 + 无模糊硬阴影）。
//! 颜色一律取 [`crate::theme::Palette`]，几何参数与 mygo 逐值对齐。
//!
//! 已知偏差（GPUI 能力边界，README 一并记录）：
//! - 悬停/按压 120ms 颜色与阴影插值：GPUI 无样式过渡，状态直切；
//! - 硬阴影的悬停位移与按压位移：无 transform，只变阴影大小；
//! - 进度条宽度过渡、spinner 旋转：改为直接就位 / 透明度脉冲。

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::px;
use gpui_kit::{
    div, AnimationExt as _, AppContext as _, Context, Div, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
};

use crate::theme::Palette;

// ---------------------------------------------------------------- 基础助手

/// 字重按 mygo 数值直填（GPUI 的 FontWeight 是 f32，可变字体生效）。
pub const W400: gpui_kit::FontWeight = gpui_kit::FontWeight(400.0);
pub const W550: gpui_kit::FontWeight = gpui_kit::FontWeight(550.0);
pub const W600: gpui_kit::FontWeight = gpui_kit::FontWeight(600.0);
pub const W650: gpui_kit::FontWeight = gpui_kit::FontWeight(650.0);
pub const W700: gpui_kit::FontWeight = gpui_kit::FontWeight(700.0);
pub const W800: gpui_kit::FontWeight = gpui_kit::FontWeight(800.0);
pub const W900: gpui_kit::FontWeight = gpui_kit::FontWeight(900.0);

/// mono 字族（mygo fontMono 栈；GPUI 单族，取栈内必装的 Consolas）。
#[cfg(target_family = "wasm")]
pub const MONO_FONT: &str = "Noto Sans";
#[cfg(not(target_family = "wasm"))]
pub const MONO_FONT: &str = "Consolas";
/// 正文/UI 字族（mygo fontUI 栈的首选）。
#[cfg(target_family = "wasm")]
pub const UI_FONT: &str = "Noto Sans";
#[cfg(not(target_family = "wasm"))]
pub const UI_FONT: &str = "Segoe UI Variable Text";
/// 页标题字族（mygo fontDisplay 栈的首选）。
#[cfg(target_family = "wasm")]
pub const DISPLAY_FONT: &str = "Noto Sans";
#[cfg(not(target_family = "wasm"))]
pub const DISPLAY_FONT: &str = "Segoe UI Variable Display";

/// 贴纸风硬阴影（d×d，0 模糊）。
pub fn hard_shadow(p: &Palette, d: f32) -> Vec<gpui_kit::BoxShadow> {
    vec![gpui_kit::BoxShadow {
        color: p.shadow,
        offset: gpui_kit::point(px(d), px(d)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// 图标元素（移植 mygo icons.go；refined 统一 1.5 线宽）。
///
/// **必须显式 `.text_color(...)`**：Svg 不继承父级文本色（继承链在交互元素等
/// 处会断），漏设=图标整体不可见（状态栏消息记录按钮、行内冲突徽章曾因此
/// "凭空消失"）。
pub fn icon(name: &str, refined: bool, size: f32) -> gpui_kit::Svg {
    gpui_kit::svg()
        .path(crate::assets::icon_path(name, refined))
        .size(px(size))
}

// ---------------------------------------------------------------- 轻量 tooltip

/// 原生 tooltip 的内容卡片：色板随皮肤/明暗现取（每次 render 读全局，支持运行时换肤）。
/// 宽度交给 GPUI 按真实文本测量，贴边时由窗口 prepaint 自动翻转收拢
/// （右溢出翻到光标左侧、下溢出翻到上方，再 clamp 进视口），不会再压成一字一行。
struct TipCard {
    text: SharedString,
}

impl gpui_kit::Render for TipCard {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            cx.try_global::<gpui_kit::component::Theme>()
                .map(|t| t.mode == gpui_kit::component::ThemeMode::Dark)
                .unwrap_or(true),
        );
        div()
            .max_w(px(320.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(5.))
            .bg(p.toast_bg)
            .border_1()
            .border_color(p.toast_line)
            .text_color(p.ink)
            .text_size(px(12.))
            .shadow(vec![gpui_kit::BoxShadow {
                color: gpui_kit::black().opacity(0.2),
                offset: gpui_kit::point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(self.text.clone())
    }
}

/// 给任意元素挂悬停提示（GPUI 原生 tooltip，窗口级绘制不占布局）。
/// 不设延迟保持 mygo 的即现行为。
pub fn with_tip<E: gpui_kit::StatefulInteractiveElement>(
    el: E,
    text: impl Into<SharedString>,
) -> E {
    let text = text.into();
    el.tooltip(move |_, cx| cx.new(|_| TipCard { text: text.clone() }).into())
        .tooltip_show_delay(std::time::Duration::ZERO)
}

// ---------------------------------------------------------------- 按钮

/// 按钮语义种类（mygo btnKind）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Default,
    Primary,
    Quiet,
    Danger,
    Success,
}

/// 按钮构造器。`render()` 出元素后由调用方接 `.on_click(...)`。
pub struct Btn {
    id: gpui_kit::ElementId,
    label: SharedString,
    icon: Option<&'static str>,
    kind: BtnKind,
    small: bool,
    disabled: bool,
    tip: Option<SharedString>,
    busy: bool,
}

pub fn button(id: impl Into<gpui_kit::ElementId>) -> Btn {
    Btn {
        id: id.into(),
        label: "".into(),
        icon: None,
        kind: BtnKind::Default,
        small: false,
        disabled: false,
        tip: None,
        busy: false,
    }
}

impl Btn {
    pub fn label(mut self, v: impl Into<SharedString>) -> Self {
        self.label = v.into();
        self
    }
    pub fn icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
        self
    }
    pub fn kind(mut self, k: BtnKind) -> Self {
        self.kind = k;
        self
    }
    pub fn primary(mut self) -> Self {
        self.kind = BtnKind::Primary;
        self
    }
    pub fn quiet(mut self) -> Self {
        self.kind = BtnKind::Quiet;
        self
    }
    pub fn danger(mut self) -> Self {
        self.kind = BtnKind::Danger;
        self
    }
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
    pub fn disabled(mut self, v: bool) -> Self {
        self.disabled = v;
        self
    }
    pub fn tip(mut self, v: impl Into<SharedString>) -> Self {
        self.tip = Some(v.into());
        self
    }
    pub fn busy(mut self, v: bool) -> Self {
        self.busy = v;
        self
    }

    /// 按当前皮肤渲染。调用方拿到元素后接 `.on_click(...)`。
    pub fn render(self, p: &Palette) -> Stateful<Div> {
        let prism = p.is_prism();
        let (bg, border, fg) = match self.kind {
            BtnKind::Primary => (p.accent, p.accent, p.accent_ink),
            BtnKind::Quiet => (p.panel.opacity(0.), p.panel.opacity(0.), p.ink2),
            BtnKind::Danger => (p.danger, p.danger, p.danger_ink),
            BtnKind::Success => (p.good, p.good, p.bg),
            BtnKind::Default => (p.panel, p.line2, p.ink),
        };
        let mut weight = if prism { W800 } else { W550 };
        if matches!(
            self.kind,
            BtnKind::Primary | BtnKind::Danger | BtnKind::Success
        ) {
            weight = if prism { W800 } else { W650 };
        }

        let (mut h, mut pad_x, fs, mut radius) = (30., 12., 12.5, 6.);
        if self.small {
            h = 26.;
            pad_x = 9.;
            radius = 5.;
        }
        if prism {
            (h, pad_x, radius) = (36., 14., 11.);
            if self.small {
                (h, pad_x, radius) = (32., 11., 10.);
            }
        }
        let hover_bg = match self.kind {
            BtnKind::Primary => p.accent2,
            BtnKind::Danger => p.danger2,
            BtnKind::Success => p.good.opacity(0.9),
            BtnKind::Default => p.panel2,
            BtnKind::Quiet => p.hover,
        };
        let hover_fg = match self.kind {
            BtnKind::Quiet => p.ink,
            _ => fg,
        };

        let mut el = div()
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .gap_1p5()
            .h(px(h))
            .px(px(pad_x))
            .rounded(px(radius))
            .bg(bg)
            .text_color(fg)
            .cursor_pointer()
            .when(self.disabled, |el| {
                el.opacity(
                    if matches!(
                        self.kind,
                        BtnKind::Primary | BtnKind::Danger | BtnKind::Success
                    ) {
                        0.62
                    } else {
                        0.5
                    },
                )
                .cursor_default()
            })
            .when(!self.disabled, |el| {
                el.hover(move |s| {
                    let mut s = s.bg(hover_bg).text_color(hover_fg);
                    if prism && self.kind != BtnKind::Quiet {
                        // web prism .btn:hover：translateY(-1px) + 投影 3→4（小钮 2→3）
                        s = s
                            .mt(px(-1.))
                            .shadow(hard_shadow(p, if self.small { 3. } else { 4. }));
                    }
                    s
                })
                .active(move |s| {
                    if prism && self.kind != BtnKind::Quiet {
                        // web prism .btn:active：translate(2px,2px) + 投影收到 1px（无底色变化）
                        return s.ml(px(2.)).mt(px(2.)).shadow(hard_shadow(p, 1.));
                    }
                    match self.kind {
                        BtnKind::Default => s.bg(p.active),
                        _ => s,
                    }
                })
            });

        if prism && self.kind != BtnKind::Quiet {
            el = el
                .border_2()
                .border_color(border)
                .shadow(hard_shadow(p, if self.small { 2. } else { 3. }));
        } else if !prism {
            el = el.border_1().border_color(border);
        }
        if let Some(tip) = self.tip {
            el = with_tip(el, tip);
        }

        let show_label = !self.label.is_empty();
        if self.busy {
            el = el.child(spinner(p, fs + 1.5, fg));
        } else if let Some(name) = self.icon {
            el = el.child(icon(name, !prism, fs + 1.5).text_color(fg));
        }
        if show_label {
            el = el.child(
                div()
                    .text_size(px(fs))
                    .font_weight(weight)
                    .whitespace_nowrap()
                    .child(self.label),
            );
        }
        el
    }
}

/// 按钮和状态栏共用 1.2 秒的脉冲节奏。只对小图标的透明度变化限频。
pub(crate) fn busy_pulse(
    id: &'static str,
    el: impl IntoElement + gpui_kit::Styled + 'static,
) -> gpui_kit::AnyElement {
    if !crate::theme::motion_enabled() {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        gpui_kit::Animation::new(std::time::Duration::from_millis(1200))
            .repeat_synced()
            .with_max_fps(30.),
        |el, v| el.opacity(1. - v.min(1. - v) * 1.3),
    )
    .into_any_element()
}

pub fn spinner(p: &Palette, size: f32, color: gpui_kit::Hsla) -> impl IntoElement {
    busy_pulse(
        "widget-spinner",
        icon("spinner", !p.is_prism(), size).text_color(color),
    )
}

// ---------------------------------------------------------------- 徽章

/// 状态徽章（mygo badge；tone 三件套来自 `Palette::tone_colors`）。
#[allow(clippy::too_many_arguments)]
pub fn badge(
    p: &Palette,
    text: impl Into<SharedString>,
    fg: gpui_kit::Hsla,
    border: gpui_kit::Hsla,
    bg: gpui_kit::Hsla,
    dot: bool,
    small: bool,
) -> Div {
    let mut fs = 11.5;
    let mut b = h_flex()
        .items_center()
        .gap(px(5.))
        .h(px(22.))
        .px_2()
        .rounded(px(5.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .whitespace_nowrap();
    if small {
        b = b.h(px(18.)).px(px(6.)).rounded(px(4.));
        fs = 11.;
    }
    if p.is_prism() {
        b = b
            .h(px(24.))
            .px(px(9.))
            .rounded(px(8.))
            .border_2()
            .border_color(p.line2)
            .shadow(hard_shadow(p, 2.));
    }
    if dot {
        b = b.child(div().size(px(4.)).rounded(px(2.)).bg(fg));
    }
    b.child(
        div()
            .text_size(px(fs))
            .font_weight(if p.is_prism() { W800 } else { W600 })
            .child(text.into()),
    )
}

/// 数字角标（mygo countBadge；prism 下 Sun 底深字）。
pub fn count_badge(p: &Palette, n: usize) -> Div {
    let (fg, border, bg) = if p.is_prism() {
        (p.ink, p.line2, p.sun)
    } else {
        (p.accent_text, p.accent.opacity(0.38), p.accent_soft)
    };
    let (h, min_w, r) = if p.is_prism() {
        (22., 26., 7.)
    } else {
        (18., 18., 9.)
    };
    let mut b = h_flex()
        .items_center()
        .justify_center()
        .h(px(h))
        .min_w(px(min_w))
        .px(px(5.))
        .rounded(px(r))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg);
    if p.is_prism() {
        b = b.border_2().shadow(hard_shadow(p, 2.));
    }
    b.child(
        div()
            .font_family(MONO_FONT)
            .text_size(px(11.))
            .font_weight(W650)
            .child(n.to_string()),
    )
}

/// 「新」徽章（发现新版本用：珊瑚胶囊内 = 反色圆点 +「新」文字,合为一体）。
pub fn new_dot_badge(p: &Palette) -> Div {
    let (bg, border, fg) = if p.is_prism() {
        (p.coral, p.line2, p.panel)
    } else {
        (p.bad, p.bad.opacity(0.4), gpui_kit::white())
    };
    let mut pill = h_flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(px(16.))
        .pl(px(5.))
        .pr(px(7.))
        .rounded(px(8.))
        .bg(bg)
        .border_1()
        .border_color(border)
        // 胶囊内的反色小圆点(视觉锚点,与「新」同处一体)
        .child(div().flex_none().size(px(5.)).rounded(px(2.5)).bg(fg))
        .child(
            div()
                .text_size(px(10.))
                .font_weight(W650)
                .text_color(fg)
                .child(i18n_key_or("mods.newBadge", "新")),
        );
    if p.is_prism() {
        pill = pill.border_2().shadow(hard_shadow(p, 1.5));
    }
    pill
}

/// i18n 取值,查不到回落 fallback(与 pages::t_or 同语义)。
fn i18n_key_or(key: &str, fallback: &str) -> SharedString {
    #[cfg(target_family = "wasm")]
    {
        let _ = key;
        fallback.to_owned().into()
    }
    #[cfg(not(target_family = "wasm"))]
    trovepal_core::i18n::lookup(key)
        .unwrap_or_else(|| fallback.to_string())
        .into()
}

/// 贴纸徽章（mygo stickerBadge：纯色块深字 + 硬阴影；倾斜因无 transform 略去）。
pub fn sticker_badge(p: &Palette, text: impl Into<SharedString>, col: gpui_kit::Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .h(px(28.))
        .px(px(11.))
        .rounded(px(8.))
        .border_2()
        .border_color(p.line2)
        .bg(col)
        .text_color(gpui_kit::rgb(0x1A1424))
        .shadow(hard_shadow(p, 3.))
        .font_weight(W800)
        .text_size(px(12.))
        .whitespace_nowrap()
        .child(text.into())
}

// ---------------------------------------------------------------- 分段控件

/// 分段控件选项。
pub struct SegOpt {
    pub id: &'static str,
    pub label: String,
    pub tip: Option<SharedString>,
}

pub fn seg_opt(id: &'static str, label: impl Into<String>) -> SegOpt {
    SegOpt {
        id,
        label: label.into(),
        tip: None,
    }
}

/// 分段控件（mygo segmented）。点击选项时回调 `on_pick(id)`。
pub fn segmented<V: 'static>(
    p: &Palette,
    key: &'static str,
    opts: Vec<SegOpt>,
    active: &str,
    small: bool,
    on_pick: impl Fn(&mut V, &'static str, &mut gpui_kit::Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> Div {
    let on_pick = std::rc::Rc::new(on_pick);
    let prism = p.is_prism();
    let mut track = if prism {
        h_flex()
            .flex_shrink(0.)
            .gap(px(3.))
            .p(px(3.))
            .rounded(px(13.))
            .bg(p.seg_track)
            .border_2()
            .border_color(p.line2)
    } else {
        h_flex()
            .flex_shrink(0.)
            .gap_1()
            .p_1()
            .rounded(px(6.))
            .bg(p.input)
            .border_1()
            .border_color(p.line)
    };
    for o in opts {
        let on = o.id == active;
        let (h, pad_x, r, fs) = if small {
            if prism {
                (28., 12., 9., 11.5)
            } else {
                (22., 8., 4., 11.5)
            }
        } else if prism {
            (28., 12., 9., 12.)
        } else {
            (24., 10., 4., 12.)
        };
        let mut fg = p.ink3;
        let mut weight = if prism { W700 } else { W550 };
        let mut bg: Option<gpui_kit::Hsla> = None;
        let mut shadow: Option<Vec<gpui_kit::BoxShadow>> = None;
        if prism {
            if on {
                bg = Some(p.seg_on);
                shadow = Some(hard_shadow(p, 2.));
                fg = p.ink;
                weight = W800;
            } else {
                fg = p.ink2;
            }
        } else if on {
            bg = Some(p.accent);
            shadow = Some(vec![gpui_kit::BoxShadow {
                color: gpui_kit::black().opacity(0.22),
                offset: gpui_kit::point(px(0.), px(1.)),
                blur_radius: px(2.),
                spread_radius: px(0.),
                inset: false,
            }]);
            fg = p.accent_ink;
            weight = W650;
        }
        let id = o.id;
        let on_pick = std::rc::Rc::clone(&on_pick);
        let mut el = div()
            .id(SharedString::from(format!("{key}-{id}")))
            .flex()
            .items_center()
            .justify_center()
            .h(px(h))
            .px(px(pad_x))
            .rounded(px(r))
            .text_size(px(fs))
            .font_weight(weight)
            .text_color(fg)
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(move |s| s.text_color(p.ink))
            .on_click(cx.listener(move |this, _, window, cx| on_pick(this, id, window, cx)));
        if let Some(bg) = bg {
            el = el.bg(bg);
        }
        if prism {
            el = el
                .border_2()
                .border_color(if on { p.line2 } else { p.seg_track });
        } else {
            el = el.border_1().border_color(p.input);
        }
        if let Some(shadow) = shadow {
            el = el.shadow(shadow);
        }
        if let Some(tip) = o.tip {
            el = with_tip(el, tip);
        }
        el = el.child(div().whitespace_nowrap().child(SharedString::from(o.label)));
        track = track.child(el);
    }
    track
}

// ---------------------------------------------------------------- 复选

/// 自绘复选行（小方框 + 标签）。调用方拿 `.on_click(...)` 接动作；
/// 运行中/处理中传 `disabled`，只显示状态不接收点击。
pub fn check_row(
    p: &Palette,
    key: impl Into<gpui_kit::ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    strong: bool,
) -> Stateful<Div> {
    let prism = p.is_prism();
    let size = if strong { 17. } else { 16. };
    let (bg, border, fg) = if checked {
        (p.accent, p.accent, p.accent_ink)
    } else {
        (p.input, p.line2, p.ink3)
    };
    let mark = if checked {
        div()
            .child(icon("check", !prism, 11.).text_color(fg))
            .into_any_element()
    } else {
        div().into_any_element()
    };
    h_flex()
        .id(key.into())
        .items_center()
        .gap(px(7.))
        .flex_shrink(0.)
        .when(disabled, |el| el.opacity(0.55).cursor_default())
        .when(!disabled, |el| {
            el.cursor_pointer().hover(|s| s.opacity(0.85))
        })
        .child(
            div()
                .size(px(size))
                .flex_shrink(0.)
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .border_1()
                .border_color(border)
                .bg(bg)
                .child(mark),
        )
        .child(
            div()
                .text_size(px(if strong { 12.5 } else { 12. }))
                .font_weight(if strong { W650 } else { W400 })
                .text_color(if disabled { p.ink3 } else { p.ink2 })
                .child(label.into()),
        )
}

// ---------------------------------------------------------------- 开关

/// 自绘开关（mygo toggle）。绕开 gpui-kit Switch 在滚动容器里拇指不动的 bug。
/// 点击回调 `on_change(新值)`。
pub fn toggle<V: 'static>(
    p: &Palette,
    key: impl Into<gpui_kit::ElementId>,
    on: bool,
    disabled: bool,
    large: bool,
    on_change: impl Fn(&mut V, bool, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let prism = p.is_prism();
    let (w, h, knob, r) = if prism {
        if large {
            (44., 24., 17., 9.)
        } else {
            (52., 28., 20., 10.)
        }
    } else if large {
        (34., 19., 13., 9.5)
    } else {
        (30., 17., 11., 8.5)
    };
    let (track, knob_color, border, bw) = if prism {
        (if on { p.mint } else { p.switch_off }, p.knob, p.line2, 2.)
    } else if on {
        (p.accent, p.accent_ink, p.accent, 1.)
    } else {
        (p.input, p.ink3, p.line2, 1.)
    };
    // GPUI 的 absolute 定位相对于内边距框（已扣除边框 bw），因此四周留白为 (h - knob) / 2 - bw
    let inset = (h - knob) / 2. - bw;
    let travel = w - h;
    let el = div()
        .relative()
        .w(px(w))
        .h(px(h))
        .flex_shrink(0.)
        .id(key.into())
        .rounded(px(r))
        .bg(track)
        .cursor_pointer()
        .when(disabled, |el| el.opacity(0.45).cursor_default())
        .when(!disabled, |el| {
            el.on_click(cx.listener(move |this, _, _, cx| on_change(this, !on, cx)))
                // web prism .switch:hover 上浮 1px
                .hover(|s| if prism { s.mt(px(-1.)) } else { s })
        })
        .when(bw > 1., |el| el.border_2().border_color(border))
        .when(bw <= 1., |el| el.border_1().border_color(border));
    let knob = div()
        .absolute()
        .top(px(inset))
        .size(px(knob))
        .rounded(px(if prism { 6. } else { knob / 2. }))
        .bg(knob_color)
        .when(prism, |el| el.border_2().border_color(p.line2));
    el.child(ToggleKnob {
        knob,
        on,
        left: inset,
        travel,
        duration_ms: if prism { 180 } else { 150 },
    })
}

// 状态只在同一个开关连续出现的帧间保留。虚拟列表新挂载的行没有旧值，
// 直接显示当前位置，避免滚动期间每个新开关都从反方向滑入并请求后续帧。
#[derive(Clone, Copy)]
struct KnobState {
    on: bool,
    slide: bool,
}

impl KnobState {
    fn next(previous: Option<Self>, on: bool, motion: bool) -> Self {
        // 交给 GPUI 的一次性动画管理进度，后续帧保留动画元素直到开关卸载。
        let slide = motion && previous.is_some_and(|old| old.on != on || old.slide);
        Self { on, slide }
    }
}

#[derive(IntoElement)]
struct ToggleKnob {
    knob: Div,
    on: bool,
    left: f32,
    travel: f32,
    duration_ms: u64,
}

impl gpui_kit::RenderOnce for ToggleKnob {
    fn render(self, window: &mut gpui_kit::Window, _: &mut gpui_kit::App) -> impl IntoElement {
        let Self {
            knob,
            on,
            left,
            travel,
            duration_ms,
        } = self;
        let slide = window.with_global_id("knob-state".into(), |id, window| {
            window.with_element_state(id, |previous, _| {
                let state = KnobState::next(previous, on, crate::theme::motion_enabled());
                (state.slide, state)
            })
        });
        if !slide {
            return knob
                .left(px(if on { left + travel } else { left }))
                .into_any_element();
        }
        knob.with_animation(
            gpui_kit::ElementId::NamedInteger("knob-slide".into(), on as u64),
            gpui_kit::Animation::new(std::time::Duration::from_millis(duration_ms))
                .with_easing(gpui_kit::component::animation::ease_out_cubic),
            move |el, v| el.left(px(left + travel * if on { v } else { 1. - v })),
        )
        .into_any_element()
    }
}

#[test]
fn knob_animates_changes_only_while_mounted() {
    for on in [false, true] {
        let mounted = KnobState::next(None, on, true);
        assert!(!mounted.slide);
        assert!(!KnobState::next(Some(mounted), on, true).slide);
        let changed = KnobState::next(Some(mounted), !on, true);
        assert!(changed.slide);
        assert!(KnobState::next(Some(changed), !on, true).slide);
        let stopped = KnobState::next(Some(changed), on, false);
        assert!(!stopped.slide);
        assert!(!KnobState::next(Some(stopped), on, true).slide);
    }
}

// ---------------------------------------------------------------- 进度条

/// 进度条（mygo progress）。`pct < 0` 为不确定进度。
pub fn progress(p: &Palette, pct: f64) -> Div {
    let prism = p.is_prism();
    let (h, r) = if prism { (15., 7.) } else { (4., 2.) };
    let mut bar = div()
        .w_full()
        .h(px(h))
        .rounded(px(r))
        .bg(if prism { p.tint_mint } else { p.line })
        .overflow_hidden()
        .relative();
    if prism {
        bar = bar.border_2().border_color(p.line2);
    }
    let fill: gpui_kit::AnyElement = if pct < 0. {
        // 不确定进度：35% 宽滑块 1100ms 循环（web: translateX(-40%→320%)）
        let slider = div()
            .h_full()
            .w(gpui_kit::relative(0.35))
            .absolute()
            .top_0()
            .bottom_0()
            .overflow_hidden()
            .when(prism, |el| {
                el.child(prism_stripes(p.mint, p.tint_mint, p.line))
            })
            .when(!prism, |el| {
                el.child(div().size_full().rounded(px(r)).bg(p.accent))
            });
        if crate::theme::motion_enabled() {
            slider
                .with_animation(
                    "widget-indet-progress",
                    gpui_kit::Animation::new(std::time::Duration::from_millis(1100)).repeat(),
                    |el, v| el.left(gpui_kit::relative(-0.35 + v * 1.35)),
                )
                .into_any_element()
        } else {
            slider.left(gpui_kit::relative(0.325)).into_any_element()
        }
    } else {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(gpui_kit::relative((pct.clamp(0., 100.) / 100.) as f32))
            .overflow_hidden()
            .when(prism, |el| {
                el.child(prism_stripes(p.mint, p.tint_mint, p.line))
            })
            .when(!prism, |el| {
                el.child(div().h_full().rounded(px(r)).bg(p.accent))
            })
            .into_any_element()
    };
    bar.child(fill)
}

/// prism 进度填充：45° mint/tint-mint 条带 + 右缘 2px 墨线
/// （web `repeating-linear-gradient(45deg, mint 0 7px, tint-mint 7px 14px)` + `border-right: 2px solid line`）。
/// GPUI 无渐变/transform，用 canvas 画平行四边形条带。
fn prism_stripes(
    mint: gpui_kit::Hsla,
    tint: gpui_kit::Hsla,
    line: gpui_kit::Hsla,
) -> gpui_kit::AnyElement {
    div()
        .size_full()
        .child(
            gpui_kit::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let paint_stripes = |window: &mut gpui_kit::Window| {
                        let h = bounds.size.height;
                        let top = bounds.origin.y;
                        let bot = bounds.origin.y + h;
                        let left = bounds.origin.x;
                        let right = left + bounds.size.width;
                        let step = px(7.);
                        // 从左缘外一个带宽处起画，保证 45° 连续铺满
                        let mut x = left - h;
                        let mut dark = true;
                        while x < right {
                            let mut pb = gpui_kit::PathBuilder::default();
                            pb.move_to(gpui_kit::point(x, bot));
                            pb.line_to(gpui_kit::point(x + h, top));
                            pb.line_to(gpui_kit::point(x + h + step, top));
                            pb.line_to(gpui_kit::point(x + step, bot));
                            if let Ok(path) = pb.build() {
                                window.paint_path(path, if dark { mint } else { tint });
                            }
                            x += step * 2.;
                            dark = !dark;
                        }
                    };
                    // Web 演示仍使用 GPUI Kit 0.9 的显式图层边界。
                    #[cfg(target_arch = "wasm32")]
                    window.paint_layer(bounds, paint_stripes);
                    #[cfg(not(target_arch = "wasm32"))]
                    window.paint_layer(paint_stripes);
                },
            )
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(2.))
                .bg(line),
        )
        .into_any_element()
}

// ---------------------------------------------------------------- 其它

/// 虚线外框(canvas 逐段画,替代 `border_dashed`)。
///
/// GPUI 的 `border_dashed` 四条边各自起笔、相位互不衔接,四角有明显断层;
/// 这里每条边 n 段等分、首尾各留半段虚线,相邻两边的半段在角上相接,视觉连续。
pub fn dashed_outline(
    color: gpui_kit::Hsla,
    thickness: f32,
    dash: f32,
    gap: f32,
) -> gpui_kit::AnyElement {
    div()
        .size_full()
        .child(
            gpui_kit::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let x0 = bounds.origin.x.as_f32();
                    let y0 = bounds.origin.y.as_f32();
                    let x1 = x0 + bounds.size.width.as_f32();
                    let y1 = y0 + bounds.size.height.as_f32();
                    paint_dashes(window, color, thickness, dash, gap, x0, y0, x1, y0);
                    paint_dashes(window, color, thickness, dash, gap, x0, y1, x1, y1);
                    paint_dashes(window, color, thickness, dash, gap, x0, y0, x0, y1);
                    paint_dashes(window, color, thickness, dash, gap, x1, y0, x1, y1);
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// 在一条轴对齐边上画虚线:两端各留半段,中间 n 段等分。
#[allow(clippy::too_many_arguments)]
fn paint_dashes(
    window: &mut gpui_kit::Window,
    color: gpui_kit::Hsla,
    thickness: f32,
    dash: f32,
    gap: f32,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
) {
    let dx = bx - ax;
    let dy = by - ay;
    let len = (dx * dx + dy * dy).sqrt();
    if len <= 0.0 {
        return;
    }
    let horizontal = dy == 0.0;
    let n = ((len / (dash + gap)).round() as i64).max(2) as f32;
    let step = len / n;
    let w = dash.min(step * 0.62);
    for i in 0..=(n as i64) {
        let c = i as f32 * step;
        let s = (c - w / 2.).max(0.);
        let e = (c + w / 2.).min(len);
        if e <= s {
            continue;
        }
        let (xa, ya) = (ax + dx * s / len, ay + dy * s / len);
        let (xb, yb) = (ax + dx * e / len, ay + dy * e / len);
        let bounds = if horizontal {
            gpui_kit::Bounds::new(
                gpui_kit::point(gpui_kit::px(xa), gpui_kit::px(ya)),
                gpui_kit::Size::new(gpui_kit::px(xb - xa), gpui_kit::px(thickness)),
            )
        } else {
            gpui_kit::Bounds::new(
                gpui_kit::point(gpui_kit::px(xa), gpui_kit::px(ya)),
                gpui_kit::Size::new(gpui_kit::px(thickness), gpui_kit::px(yb - ya)),
            )
        };
        window.paint_quad(gpui_kit::fill(bounds, color));
    }
}

/// 图标按钮（mygo iconButton：refined 26×26；prism 30×30 描边硬阴影）。
pub fn icon_button<T: 'static>(
    p: &Palette,
    key: impl Into<gpui_kit::ElementId>,
    name: &'static str,
    tip: impl Into<SharedString>,
    disabled: bool,
    on_click: impl Fn(&mut T, &mut gpui_kit::Window, &mut Context<T>) + 'static,
    cx: &mut Context<T>,
) -> Stateful<Div> {
    let prism = p.is_prism();
    // web prism 图标块按钮（modtools-refresh/import-icon-btn 族）：30×26 r8 + 2px 投影
    let (w, h, r) = if prism {
        (30., 26., 8.)
    } else {
        (26., 26., 5.)
    };
    let mut el = div()
        .id(key.into())
        .flex()
        .items_center()
        .justify_center()
        .w(px(w))
        .h(px(h))
        .rounded(px(r))
        .cursor_pointer()
        .text_color(if prism { p.ink } else { p.ink3 })
        .when(prism, |el| {
            el.border_2()
                .border_color(p.line2)
                .bg(p.panel)
                .shadow(hard_shadow(p, 2.))
        })
        .when(disabled, |el| el.opacity(0.5).cursor_default())
        .when(!disabled, |el| {
            el.hover(move |s| {
                if prism {
                    // web .modtools-refresh:hover：translateY(-1px) + 投影 2→3
                    s.mt(px(-1.)).shadow(hard_shadow(p, 3.)).text_color(p.ink)
                } else {
                    s.bg(p.hover).text_color(p.ink)
                }
            })
            .active(move |s| {
                // web :active：translate(1px,1px) + 投影收到 1px
                if prism {
                    s.ml(px(1.)).mt(px(1.)).shadow(hard_shadow(p, 1.))
                } else {
                    s.bg(p.active)
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        });
    el = with_tip(el, tip);
    el.child(icon(name, !prism, 14.).text_color(if prism { p.ink } else { p.ink3 }))
}

/// 文字链接（mygo link：强调色，悬停下划线）。
///
/// 回调带 `window`：与 on_click 的既有约定一致；需要操作输入框等
/// 要 window 的 API（如清空搜索词）时用得上。
pub fn link<T: 'static>(
    p: &Palette,
    key: impl Into<gpui_kit::ElementId>,
    text: impl Into<SharedString>,
    mono: bool,
    on_click: impl Fn(&mut T, &mut gpui_kit::Window, &mut Context<T>) + 'static,
    cx: &mut Context<T>,
) -> Stateful<Div> {
    div()
        .id(key.into())
        .cursor_pointer()
        .min_w_0()
        .text_color(p.accent_text)
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(
            div()
                .when(mono, |el| el.font_family(MONO_FONT).text_size(px(11.5)))
                .when(!mono, |el| el.text_size(px(12.5)))
                // 链接常用来放路径：必须单行 + 省略，否则会把所在行的 flex 撑破
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .hover(|s| s.underline())
                .child(text.into()),
        )
}

/// 空态（mygo emptyState：图标块 + 标题 + 说明 + 额外内容）。
pub fn empty_state(
    p: &Palette,
    ico: &'static str,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    extra: Option<gpui_kit::AnyElement>,
) -> Div {
    let prism = p.is_prism();
    let mut boxel = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(46.))
        .rounded(px(14.))
        .mb(px(6.))
        .border_1()
        .border_color(p.line);
    if prism {
        boxel = boxel
            .border_2()
            .border_color(p.line2)
            .bg(p.tint_purple)
            .shadow(hard_shadow(p, 3.));
    } else {
        boxel = boxel.bg(p.panel2);
    }
    boxel = boxel.child(icon(ico, !prism, 23.).text_color(p.ink3));
    let mut col = v_flex()
        .items_center()
        .gap_1()
        .px(px(26.))
        .py(px(16.))
        .w_full()
        .text_color(p.ink3)
        .child(boxel);
    let title = title.into();
    if !title.is_empty() {
        col = col.child(
            div()
                .text_size(px(14.))
                .font_weight(W600)
                .text_color(p.ink)
                .child(title),
        );
    }
    let text = text.into();
    if !text.is_empty() {
        col = col.child(
            div()
                .text_size(px(12.))
                .max_w(px(420.))
                .text_center()
                .child(text),
        );
    }
    if let Some(extra) = extra {
        col = col.child(div().mt_2().child(extra));
    }
    col
}

/// 分组小标题（mygo sectionTitle）。
pub fn section_title(p: &Palette, ico: &'static str, text: impl Into<SharedString>) -> Div {
    h_flex()
        .items_center()
        .gap(px(6.))
        .mt_1()
        .mb(px(2.))
        .text_color(p.ink2)
        .child(icon(ico, !p.is_prism(), 13.).text_color(p.ink2))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(W650)
                .child(text.into()),
        )
}

/// 键帽（Ctrl T 之类）。
pub fn kbd(p: &Palette, text: impl Into<SharedString>) -> Div {
    let prism = p.is_prism();
    let mut k = div()
        .px_1()
        .rounded(px(if prism { 5. } else { 3. }))
        .border_1()
        .border_color(p.line2)
        .text_color(p.ink3)
        .font_family(MONO_FONT)
        .text_size(px(10.5))
        .child(text.into());
    if prism {
        k = k.border_2().border_color(p.line_soft);
    }
    k
}

/// 输入框外壳:常态 1px 细边(line2),聚焦换柔和 accent 边。
///
/// 为什么自绘:gpui-component Input 的常态边框取 `theme.input`——与应用给它配的
/// 输入框背景色同源(深色下背景还由它混 30% 透明而来),边框与底色几乎同色,
/// 视觉上等于无边框;聚焦边框取 `theme.ring`(全量 accent)则过于突兀。
/// 外壳按聚焦态换边色,内部 Input 关掉 `focus_bordered`,避免双层边。
pub(crate) fn input_shell(p: &Palette, focused: bool, el: impl IntoElement) -> Div {
    div()
        .rounded(px(if p.is_prism() { 11. } else { 6. })) // 对齐 theme.radius,贴合组件圆角
        .border_1()
        .border_color(if focused {
            p.accent.opacity(0.6)
        } else {
            p.line2
        })
        .child(el)
}

/// 输入框/文本域实体当前是否聚焦（统一经 AnyInputState 取焦点句柄）。
/// Entity<InputState> / Entity<TextareaState> 都实现了 Into<AnyInputState>。
pub(crate) fn input_focused(
    state: impl Into<gpui_kit::component::input::AnyInputState>,
    cx: &gpui_kit::App,
    window: &gpui_kit::Window,
) -> bool {
    state.into().focus_handle(cx).is_focused(window)
}
