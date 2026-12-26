//! 原生 HSV 二维色盘取色器：平日只显示色块，点击弹出 SV 渐变面板 + 彩虹色相条 + 实时预览。
//!
//! 拖拽期间使用 Win32 `GetCursorPos` + `GetAsyncKeyState(VK_LBUTTON)` 做窗口外追踪，
//! 鼠标即使移出客户端窗口也能继续贴边拖动，松手即自动保存。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::{
    Bounds, Context, Div, InteractiveElement as _, MouseButton, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, canvas, div, linear_color_stop,
    linear_gradient, px, rgb, transparent_black,
};

use crate::shell::AppShell;
use crate::theme::Palette;
use crate::widgets;

pub const SV_W: f32 = 264.;
pub const SV_H: f32 = 128.;
pub const HUE_H: f32 = 14.;

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct WinPoint {
    x: i32,
    y: i32,
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn GetCursorPos(lp_point: *mut WinPoint) -> i32;
    fn GetAsyncKeyState(v_key: i32) -> i16;
}

/// 读取全局屏幕光标坐标（物理像素）。
pub fn screen_cursor_pos() -> Option<(f32, f32)> {
    #[cfg(windows)]
    unsafe {
        let mut pt = WinPoint::default();
        if GetCursorPos(&mut pt) != 0 {
            return Some((pt.x as f32, pt.y as f32));
        }
    }
    None
}

/// 检查鼠标左键当前是否处于按下状态。
pub fn left_mouse_down() -> bool {
    #[cfg(windows)]
    unsafe {
        return (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0;
    }
    #[cfg(not(windows))]
    false
}

/// `(h, s, v)`（各 0.0..=1.0）转 24-bit RGB。
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h = (h.rem_euclid(1.0)) * 6.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let i = h.floor() as i32;
    let f = h - h.floor();
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    let (r, g, b) = match i.rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    let to_u8 = |c: f32| (c * 255.0).round().clamp(0.0, 255.0) as u32;
    (to_u8(r) << 16) | (to_u8(g) << 8) | to_u8(b)
}

/// 24-bit RGB 转 `(h, s, v)`（各 0.0..=1.0）。
pub fn rgb_to_hsv(color: u32) -> (f32, f32, f32) {
    let r = ((color >> 16) & 0xFF) as f32 / 255.0;
    let g = ((color >> 8) & 0xFF) as f32 / 255.0;
    let b = (color & 0xFF) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if (max - g).abs() <= 1e-6 {
        (((b - r) / delta) + 2.0) / 6.0
    } else {
        (((r - g) / delta) + 4.0) / 6.0
    };
    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h.clamp(0.0, 1.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// 取色器共享的几何缓存。
#[derive(Clone, Default)]
pub struct PickerBounds {
    pub sv: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub hue: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub trigger: Rc<Cell<Option<Bounds<Pixels>>>>,
}

pub fn sv_from_point(bounds: Bounds<Pixels>, x: Pixels, y: Pixels) -> (f32, f32) {
    let w: f32 = bounds.size.width.into();
    let h: f32 = bounds.size.height.into();
    let ox: f32 = bounds.origin.x.into();
    let oy: f32 = bounds.origin.y.into();
    let px_x: f32 = x.into();
    let px_y: f32 = y.into();
    let s = ((px_x - ox) / w.max(1.0)).clamp(0.0, 1.0);
    let v = 1.0 - ((px_y - oy) / h.max(1.0)).clamp(0.0, 1.0);
    (s, v)
}

pub fn hue_from_point(bounds: Bounds<Pixels>, x: Pixels) -> f32 {
    let w: f32 = bounds.size.width.into();
    let ox: f32 = bounds.origin.x.into();
    let px_x: f32 = x.into();
    ((px_x - ox) / w.max(1.0)).clamp(0.0, 1.0)
}

impl AppShell {
    /// 设置页平日显示的紧凑触发器：色块 + `#RRGGBB` + 重置按钮。
    pub(crate) fn render_color_trigger(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let (h, s, v) = self.picker_hsv;
        let cur_rgb = hsv_to_rgb(h, s, v);
        let cur_color = rgb(cur_rgb);
        let hex_label = format!("#{cur_rgb:06X}");
        let open = self.picker_open;
        let trig_bounds = self.picker_bounds.trigger.clone();

        h_flex()
            .items_center()
            .gap(px(8.))
            .child(
                h_flex()
                    .id("accent-picker-trigger")
                    .relative()
                    .items_center()
                    .gap(px(8.))
                    .h(px(30.))
                    .pl(px(6.))
                    .pr(px(10.))
                    .rounded(p.radius_sm())
                    .border_1()
                    .border_color(if open { p.accent } else { p.line2 })
                    .bg(if open { p.accent_soft } else { p.panel })
                    .cursor_pointer()
                    .hover(move |s| s.border_color(p.accent))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.picker_open = !this.picker_open;
                        cx.notify();
                    }))
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                trig_bounds.set(Some(bounds));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(
                        div()
                            .size(px(18.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(p.line2)
                            .bg(cur_color)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .font_family(widgets::MONO_FONT)
                            .text_size(px(12.))
                            .font_weight(widgets::W600)
                            .text_color(p.ink)
                            .child(hex_label),
                    ),
            )
            .child(
                widgets::button("reset-theme-prefs")
                    .small()
                    .kind(widgets::BtnKind::Quiet)
                    .label("重置")
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.reset_theme_prefs(cx))),
            )
    }

    /// 点击色块后弹出的浮动取色盘（点击外部遮罩或 Esc 关闭）。
    pub(crate) fn overlay_hsv_picker(
        &self,
        window: &gpui_kit::Window,
        cx: &mut Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let (h, s, v) = self.picker_hsv;
        let pure_hue = rgb(hsv_to_rgb(h, 1.0, 1.0));
        let cur_rgb = hsv_to_rgb(h, s, v);
        let cur_color = rgb(cur_rgb);
        let hex_label = format!("#{cur_rgb:06X}");

        let sv_bounds = self.picker_bounds.sv.clone();
        let hue_bounds = self.picker_bounds.hue.clone();

        let thumb_x = (s * SV_W - 7.).clamp(0., SV_W - 14.);
        let thumb_y = ((1.0 - v) * SV_H - 7.).clamp(0., SV_H - 14.);
        let hue_x = (h * SV_W - 8.).clamp(0., SV_W - 16.);

        // 计算弹窗位置：贴着触发器右对齐下方弹出，并防止越出窗口边缘
        let vw: f32 = window.viewport_size().width.into();
        let vh: f32 = window.viewport_size().height.into();
        let pop_w = SV_W + 22.;
        let pop_h = 226.;
        let (left, top) = if let Some(tb) = self.picker_bounds.trigger.get() {
            let tx: f32 = tb.origin.x.into();
            let ty: f32 = tb.origin.y.into();
            let tw: f32 = tb.size.width.into();
            let th: f32 = tb.size.height.into();
            let l = (tx + tw - pop_w).clamp(12., (vw - pop_w - 12.).max(12.));
            let t = if ty + th + 6. + pop_h <= vh - 12. {
                ty + th + 6.
            } else {
                (ty - pop_h - 6.).max(44.)
            };
            (l, t)
        } else {
            ((vw - pop_w - 32.).max(12.), 180.)
        };

        // 二维 SV 渐变面板
        let sv_panel = div()
            .id("accent-sv-panel")
            .relative()
            .w(px(SV_W))
            .h(px(SV_H))
            .rounded(px(8.))
            .cursor_crosshair()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(rgb(0xFFFFFF), 0.),
                        linear_color_stop(pure_hue, 1.),
                    ))
                    .child(
                        div().absolute().inset_0().bg(linear_gradient(
                            180.,
                            linear_color_stop(transparent_black(), 0.),
                            linear_color_stop(rgb(0x000000), 1.),
                        )),
                    ),
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        sv_bounds.set(Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(thumb_x))
                    .top(px(thumb_y))
                    .size(px(14.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xFFFFFF))
                    .bg(cur_color)
                    .shadow_md(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                    this.start_picker_drag(1, ev.position.x, ev.position.y, window, cx);
                }),
            );

        // 彩虹色相滑条
        let stops = [
            (0xFF0000u32, 0xFFFF00u32),
            (0xFFFF00u32, 0x00FF00u32),
            (0x00FF00u32, 0x00FFFFu32),
            (0x00FFFFu32, 0x0000FFu32),
            (0x0000FFu32, 0xFF00FFu32),
            (0xFF00FFu32, 0xFF0000u32),
        ];
        let mut bar_fill = h_flex().size_full();
        for (a, b) in stops {
            bar_fill = bar_fill.child(div().flex_1().h_full().bg(linear_gradient(
                90.,
                linear_color_stop(rgb(a), 0.),
                linear_color_stop(rgb(b), 1.),
            )));
        }

        let hue_bar = div()
            .id("accent-hue-bar")
            .relative()
            .w(px(SV_W))
            .h(px(16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(
                div()
                    .w_full()
                    .h(px(HUE_H))
                    .rounded_full()
                    .overflow_hidden()
                    .child(bar_fill),
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        hue_bounds.set(Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(hue_x))
                    .top(px(0.))
                    .size(px(16.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xFFFFFF))
                    .bg(pure_hue)
                    .shadow_md(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                    this.start_picker_drag(2, ev.position.x, ev.position.y, window, cx);
                }),
            );

        let readout = h_flex()
            .w(px(SV_W))
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(24.))
                    .rounded_full()
                    .border_1()
                    .border_color(p.line2)
                    .bg(cur_color)
                    .flex_none(),
            )
            .child(
                h_flex()
                    .flex_1()
                    .h(px(28.))
                    .px(px(10.))
                    .items_center()
                    .rounded(p.radius_sm())
                    .border_1()
                    .border_color(p.line2)
                    .bg(p.input)
                    .child(
                        div()
                            .font_family(widgets::MONO_FONT)
                            .text_size(px(12.5))
                            .font_weight(widgets::W600)
                            .text_color(p.ink)
                            .child(hex_label),
                    ),
            )
            .child(
                widgets::button("picker-done")
                    .small()
                    .primary()
                    .label("完成")
                    .render(&p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.picker_open = false;
                        cx.notify();
                    })),
            );

        let panel = v_flex()
            .id("accent-picker-panel")
            .occlude()
            .absolute()
            .left(px(left))
            .top(px(top))
            .gap(px(10.))
            .p(px(10.))
            .rounded(p.radius())
            .border_1()
            .border_color(p.line2)
            .bg(p.panel)
            .shadow_xl()
            .child(sv_panel)
            .child(hue_bar)
            .child(readout);

        div()
            .id("accent-picker-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.picker_open = false;
                    cx.notify();
                }),
            )
            .child(panel)
    }
}
