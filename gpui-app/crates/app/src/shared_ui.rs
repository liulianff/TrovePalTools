//! Desktop and browser presentation. Each shell supplies its own actions.
use crate::theme::Palette;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::StatefulInteractiveElement as _;
use gpui_kit::{
    div, px, AnyElement, Div, ElementId, Hsla, InteractiveElement as _, ParentElement as _,
    Stateful, Styled as _,
};

pub(crate) fn sidebar(p: &Palette, header: impl gpui_kit::IntoElement) -> Div {
    let prism = p.is_prism();
    let mut header_wrap = div().w_full().pb_2();
    if prism {
        header_wrap = header_wrap
            .px_1()
            .pb(px(10.))
            .border_b_2()
            .border_dashed()
            .border_color(p.line_soft);
    } else {
        header_wrap = header_wrap
            .pt(px(2.))
            .border_b_1()
            .border_color(p.line);
    }
    let header_wrap = header_wrap.child(header);

    let mut side = v_flex()
        .w(px(224.))
        .h_full()
        .flex_none()
        .pt(px(10.))
        .px_2()
        .pb_2()
        .bg(p.side_bg)
        .border_r_1()
        .border_color(p.line);
    if prism {
        side = side
            .w(px(212.))
            .pt(px(11.))
            .px(px(10.))
            .pb(px(10.))
            .gap(px(10.))
            .border_r_2()
            .border_color(p.line2);
    }

    side.child(header_wrap).when(prism, |el| {
        // 贴纸风专属彩砖（紫/珊瑚/日/薄荷/天）
        el.child(h_flex().gap(px(5.)).px(px(2.)).children(
            [p.purple, p.coral, p.sun, p.mint, p.p_sky].map(|c| {
                div()
                    .flex_1()
                    .h(px(8.))
                    .rounded(px(3.))
                    .border_2()
                    .border_color(p.line2)
                    .bg(c)
            }),
        ))
    })
}

pub(crate) fn nav_group_label(p: &Palette, text: impl Into<gpui_kit::SharedString>) -> Div {
    div()
        .w_full()
        .px(px(10.))
        .pt(px(10.))
        .pb(px(3.))
        .text_size(px(11.))
        .font_weight(crate::widgets::W600)
        .text_color(p.ink3)
        .child(text.into())
}

/// 侧栏导航项（Monolith 桌面风）：单行紧凑布局；选中态使用圆角填充背景 + 强调色图标，
/// 不再使用左侧竖条或双行副标题。
#[allow(clippy::too_many_arguments)]
pub(crate) fn nav_entry(
    p: &crate::theme::Palette,
    _idx: usize,
    id: &'static str,
    ico: &'static str,
    title: String,
    _sub: String,
    kbd: &'static str,
    active: bool,
    mods_count: usize,
    new_badge: bool,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (fg, ico_fg) = if active {
        (p.ink, p.accent_text)
    } else {
        (p.ink2, p.ink3)
    };
    let mut el = div()
        .id(id)
        .w_full()
        .flex()
        .items_center()
        .gap(px(9.))
        .px(px(10.))
        .py(px(7.))
        .rounded(p.radius_sm())
        .cursor_pointer();
    if active {
        el = el.bg(p.accent_soft);
    } else {
        el = el.hover(move |s| s.bg(p.hover).text_color(p.ink));
    }
    let tip = if kbd.is_empty() {
        title.clone()
    } else {
        format!("{title} · {kbd}")
    };
    crate::widgets::with_tip(el, tip)
        .text_color(fg)
        .child(crate::widgets::icon(ico, true, 15.5).text_color(ico_fg))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .font_weight(if active {
                    crate::widgets::W600
                } else {
                    crate::widgets::W400
                })
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(title),
        )
        .when(mods_count > 0, |el| {
            el.child(crate::widgets::count_badge(p, mods_count))
        })
        .when(new_badge, |el| el.child(crate::widgets::new_dot_badge(p)))
}

/// 侧栏底部项：选中态同样使用圆角填充，去掉左侧强调条。
#[allow(clippy::too_many_arguments)]
pub(crate) fn foot_entry(
    p: &crate::theme::Palette,
    id: &'static str,
    ico: &'static str,
    label: String,
    kbd: &'static str,
    active: bool,
    danger: bool,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let fg = if active { p.ink } else { p.ink2 };
    let ico_fg = if danger {
        p.bad_text
    } else if active {
        p.accent_text
    } else {
        p.ink3
    };
    let mut el = div()
        .id(id)
        .w_full()
        .flex()
        .items_center()
        .gap(px(9.))
        .px(px(10.))
        .py(px(6.))
        .rounded(p.radius_sm())
        .cursor_pointer();
    if active {
        el = el.bg(p.accent_soft);
    } else if danger {
        el = el.hover(move |s| s.bg(p.bad.opacity(0.10)).text_color(p.bad_text));
    } else {
        el = el.hover(move |s| s.bg(p.hover).text_color(p.ink));
    }
    let mut el = el
        .text_color(fg)
        .child(crate::widgets::icon(ico, true, 14.5).text_color(ico_fg))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(if active {
                    crate::widgets::W600
                } else {
                    crate::widgets::W400
                })
                .flex_1()
                .whitespace_nowrap()
                .overflow_hidden()
                .child(label),
        );
    if !kbd.is_empty() {
        el = el.child(crate::widgets::kbd(p, kbd));
    }
    el
}

pub(crate) fn mod_row(
    p: &Palette,
    id: ElementId,
    enabled: bool,
    has_conflicts: bool,
    conflicts_open: bool,
    min_height: f32,
) -> Stateful<Div> {
    let prism = p.is_prism();
    let mut row = v_flex()
        .id(id)
        .w_full()
        // 右侧留白：列表容器已给滚动条让出 14px 专用条（见 mods/list.rs），
        // 行内再留 16px 作为内容与滚动条之间的空隙（总留白与旧版一致）。
        .pl(px(14.))
        .pr(px(16.))
        .py(px(7.))
        // 收起态沿用原行高，展开态由列表测量布局后的实际高度。
        .min_h(px(if conflicts_open { 58. } else { min_height }))
        .flex_none()
        .border_b_1()
        .border_color(p.line)
        .overflow_hidden()
        .relative()
        .when(!enabled, |el| el.opacity(0.62))
        .hover(move |s| {
            let s = s.bg(p.hover);
            if enabled {
                s
            } else {
                s.opacity(0.92)
            }
        });
    // 冲突左侧红条（仅 refined）
    if has_conflicts && !prism {
        row = row.child(
            div()
                .absolute()
                .left(px(4.))
                .top(px(24.))
                .w(px(3.))
                .h(px(32.))
                .rounded(px(2.))
                .bg(p.bad.opacity(0.85)),
        );
    }

    row
}

pub(crate) fn mod_thumb(p: &Palette, id: ElementId) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(52.))
        .h(px(38.))
        .rounded(px(7.))
        .overflow_hidden()
        .flex_none()
        .bg(p.thumb)
        .border_1()
        .border_color(p.line)
        .flex()
        .items_center()
        .justify_center()
}

pub(crate) fn mods_toolbar(p: &Palette) -> Div {
    let prism = p.is_prism();
    let mut boxel = v_flex()
        .w_full()
        .gap(px(5.))
        .py(px(6.))
        .px(px(9.))
        .rounded(px(if prism { 16. } else { 8. }));
    if prism {
        boxel = boxel
            .border_2()
            .border_color(p.line2)
            .bg(p.panel)
            .shadow(crate::widgets::hard_shadow(p, 3.));
    } else {
        boxel = boxel.border_1().border_color(p.line).bg(p.panel);
    }

    boxel
}

pub(crate) fn page_header_with_actions(
    p: &Palette,
    title: String,
    subtitle: String,
    page: &str,
    actions: Option<gpui_kit::AnyElement>,
) -> Div {
    let prism = p.is_prism();
    let mut col = v_flex().flex_1().min_w_0();
    let mut head = div()
        .font_family(crate::widgets::DISPLAY_FONT)
        .text_size(px(if prism { 25. } else { 21. }))
        .font_weight(if prism {
            crate::widgets::W900
        } else {
            crate::widgets::W650
        })
        // 字距 -0.2 无对应 API,略去(仅 prism,视觉差异极小)
        .text_color(p.ink)
        .child(title);
    if prism {
        // 手绘波浪线（100×8，线宽 3.6；main 紫/mods 天/settings 薄荷/about 日）
        let col_ = match page {
            "mods" => p.p_sky,
            "catalog" => p.coral,
            "settings" => p.mint,
            "about" => p.sun,
            _ => p.purple,
        };
        head = head.child(
            crate::widgets::icon("scribble", false, 8.)
                .w(px(100.))
                .h(px(8.))
                .mt(px(1.))
                .text_color(col_),
        );
    }
    col = col.child(head);
    if !subtitle.is_empty() {
        col = col.child(
            div()
                .text_size(px(12.5))
                .text_color(p.ink3)
                .mt(px(5.))
                .child(subtitle),
        );
    }
    let mut row = h_flex()
        .items_start()
        .justify_between()
        .gap(px(16.))
        .mb(px(12.))
        .child(col);
    if let Some(actions) = actions {
        row = row.child(
            h_flex()
                .items_center()
                .gap(px(7.))
                .pt(px(2.))
                .child(actions),
        );
    }
    row
}

/// Full application chrome; platforms supply controls instead of exposing system actions.
pub(crate) fn app_chrome(
    p: &Palette,
    background: Hsla,
    foreground: Hsla,
    title: impl gpui_kit::IntoElement,
    sidebar: impl gpui_kit::IntoElement,
    content: impl gpui_kit::IntoElement,
    status: impl gpui_kit::IntoElement,
) -> Div {
    v_flex()
        .size_full()
        .bg(background)
        .text_color(foreground)
        .child(title)
        .when(p.is_prism(), |el| {
            el.child(h_flex().h(px(3.)).w_full().flex_none().children(
                [p.purple, p.coral, p.sun, p.mint, p.p_sky].map(|c| div().flex_1().h_full().bg(c)),
            ))
        })
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .child(sidebar)
                .child(content),
        )
        .child(status)
}

pub(crate) fn titlebar_frame(p: &Palette) -> Stateful<Div> {
    let prism = p.is_prism();
    h_flex()
        .id("titlebar")
        .h(px(if prism { 40. } else { 38. }))
        .flex_none()
        .items_center()
        .pl_3()
        .pr(px(if prism { 8. } else { 6. }))
        .bg(p.title_bg)
        .text_color(p.ink)
        .when(!prism, |bar| bar.border_b_1().border_color(p.line))
}

pub(crate) fn titlebar_brand(p: &Palette, page_name: String) -> Div {
    let prism = p.is_prism();
    h_flex()
        .items_center()
        .gap_2()
        .flex_none()
        .min_w_0()
        .child(gpui_kit::img("brand.png").size(px(if prism { 24. } else { 18. })))
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(if prism {
                    crate::widgets::W800
                } else {
                    crate::widgets::W600
                })
                .whitespace_nowrap()
                .child("TrovePal Tools"),
        )
        .child(div().text_size(px(13.)).text_color(p.ink3).child("·"))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.ink3)
                .whitespace_nowrap()
                .child(page_name),
        )
}

pub(crate) fn statusbar_frame(p: &Palette) -> Div {
    let prism = p.is_prism();
    h_flex()
        .h(px(if prism { 32. } else { 28. }))
        .flex_none()
        .items_center()
        .gap(px(7.))
        .px_3()
        .bg(p.status_bg)
        .text_size(px(11.5))
        .text_color(p.ink3)
        .when(prism, |bar| bar.border_t_2().border_color(p.line2))
        .when(!prism, |bar| bar.border_t_1().border_color(p.line))
}

pub(crate) fn sidebar_footer(p: &Palette) -> Div {
    if p.is_prism() {
        v_flex()
            .gap(px(8.))
            .pt(px(12.))
            .border_t_2()
            .border_dashed()
            .border_color(p.line_soft)
    } else {
        v_flex()
            .gap(px(1.))
            .pt_2()
            .border_t_1()
            .border_color(p.line)
    }
}

pub(crate) fn list_page_frame(p: &Palette, id: &'static str) -> Stateful<Div> {
    let prism = p.is_prism();
    v_flex()
        .id(id)
        .size_full()
        .min_h_0()
        .gap(px(6.))
        .px(px(if prism { 28. } else { 24. }))
        .pt(px(if prism { 12. } else { 10. }))
        .pb(px(if prism { 14. } else { 8. }))
}

pub(crate) fn mods_toolbar_row(search: AnyElement, controls: AnyElement) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .gap(px(7.))
        .child(div().w(px(216.)).flex_none().child(search))
        .child(controls)
}

pub(crate) fn list_panel_frame(p: &Palette, id: &'static str) -> Stateful<Div> {
    let panel = v_flex()
        .id(id)
        .flex_1()
        .min_h_0()
        .rounded(px(if p.is_prism() { 16. } else { 8. }))
        .overflow_hidden()
        .bg(p.panel);
    if p.is_prism() {
        panel
            .border_2()
            .border_color(p.line2)
            .shadow(crate::widgets::hard_shadow(p, 4.))
    } else {
        panel.border_1().border_color(p.line)
    }
}

pub(crate) fn mods_list_count(p: &Palette, text: String) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .gap(px(10.))
        .min_h(px(28.))
        .py(px(4.))
        .px(px(14.))
        .border_b_1()
        .border_color(p.line)
        .bg(p.panel2)
        .text_size(px(12.))
        .text_color(p.ink3)
        .child(text)
        .child(div().flex_1())
}

pub(crate) fn mods_chip(
    p: &Palette,
    key: ElementId,
    label: String,
    active: bool,
    closable: bool,
) -> Stateful<Div> {
    let prism = p.is_prism();
    let mut chip = h_flex()
        .id(key)
        .items_center()
        .gap(px(5.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(12.))
        .cursor_pointer()
        .whitespace_nowrap()
        .border_1();
    if active {
        chip = chip
            .bg(p.accent_soft)
            .border_color(p.accent.opacity(0.38))
            .text_color(p.accent_text);
        if prism {
            chip = chip.bg(p.tint_purple).text_color(p.ink);
        }
    } else {
        chip = chip
            .border_color(p.line)
            .bg(p.input)
            .text_color(p.ink2)
            .hover(move |s| s.border_color(p.line2).text_color(p.ink));
    }
    chip.child(
        div()
            .text_size(px(11.5))
            .font_weight(crate::widgets::W600)
            .child(label),
    )
    .when(closable, |el| {
        el.child(crate::widgets::icon("close", !prism, 11.).text_color(p.ink3))
    })
}

pub(crate) fn mod_thumb_placeholder(p: &Palette, name: &str) -> Div {
    let glyph = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    if !p.is_prism() {
        return div().text_size(px(14.)).text_color(p.ink3).child(glyph);
    }
    // Fixed width makes the same sample produce the same color in Windows and WASM.
    let hash = name.bytes().fold(5381u64, |h, b| {
        h.wrapping_mul(33).wrapping_add(u64::from(b))
    });
    let sum: u64 = name.bytes().map(u64::from).sum();
    let color = [p.purple, p.coral, p.sun, p.mint, p.p_sky]
        [((hash.wrapping_mul(31).wrapping_add(sum) % 997) % 5) as usize];
    div()
        .size_full()
        .rounded(px(9.))
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(px(16.))
                .font_weight(crate::widgets::W700)
                .text_color(p.ink)
                .child(glyph),
        )
}

pub(crate) fn mods_page_frame(p: &Palette) -> Stateful<Div> {
    list_page_frame(p, "mods-page")
}
pub(crate) fn mods_list_frame(p: &Palette) -> Stateful<Div> {
    list_panel_frame(p, "mods-list-panel")
}
pub(crate) fn page_scroll_frame(p: &Palette, id: &'static str) -> Stateful<Div> {
    let prism = p.is_prism();
    v_flex()
        .id(id)
        .size_full()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(if prism { 28. } else { 24. }))
        .pt(px(if prism { 12. } else { 16. }))
        .pb(px(if prism { 18. } else { 12. }))
}
pub(crate) fn panel(p: &Palette, prism_radius: f32, shadow: f32) -> Div {
    let card = v_flex()
        .w_full()
        .rounded(px(if p.is_prism() { prism_radius } else { 8. }))
        .bg(p.panel);
    if p.is_prism() {
        card.border_2()
            .border_color(p.line2)
            .shadow(crate::widgets::hard_shadow(p, shadow))
    } else {
        card.border_1().border_color(p.line)
    }
}
pub(crate) fn settings_group(p: &Palette, ico: &'static str, label: String, body: Div) -> Div {
    let prism = p.is_prism();
    let mut panel = v_flex().w_full().rounded(px(if prism { 16. } else { 8. }));
    if prism {
        panel = panel
            .border_2()
            .border_color(p.line2)
            .bg(p.panel)
            .shadow(crate::widgets::hard_shadow(p, 3.));
    } else {
        panel = panel.border_1().border_color(p.line).bg(p.panel);
    }
    v_flex()
        .w_full()
        .child(crate::widgets::section_title(p, ico, label))
        .child(panel.child(div().w_full().px(px(14.)).py(px(4.)).child(body)))
}

/// 一行设置(mygo setLine):左标题+说明,右控件。
/// web:行高 46;prism 行间 2px 虚线分隔,refined 1px 实线。
pub(crate) fn set_line(
    p: &Palette,
    key: &'static str,
    title: String,
    desc: String,
    ctl: AnyElement,
) -> Stateful<Div> {
    let prism = p.is_prism();
    let line = h_flex()
        .id(key)
        .w_full()
        .items_center()
        .gap(px(12.))
        .min_h(px(46.))
        .py(px(8.));
    let line = if prism {
        line.border_b_2().border_dashed().border_color(p.line_soft)
    } else {
        line.border_b_1().border_color(p.line_soft)
    };
    line.child(
        v_flex()
            .gap(px(2.))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(crate::widgets::W600)
                    .child(title),
            )
            .when(!desc.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(if p.is_prism() { p.ink2 } else { p.ink3 })
                        .child(desc),
                )
            }),
    )
    .child(h_flex().items_center().gap(px(8.)).flex_none().child(ctl))
}

/// 模组管理与模组下载通用的分类标签胶囊（玉绿实心 / 选中态转主题强调色）。
pub(crate) fn mod_tag_pill(
    p: &Palette,
    id: impl Into<ElementId>,
    label: String,
    selected: bool,
) -> Stateful<Div> {
    let (bg, fg) = if selected {
        (p.accent, p.accent_ink)
    } else if p.dark {
        (p.good, p.panel)
    } else {
        (p.good, gpui_kit::white())
    };
    div()
        .id(id.into())
        .cursor_pointer()
        .flex()
        .items_center()
        .h(px(20.))
        .px(px(8.))
        .rounded(px(10.))
        .bg(bg)
        .text_size(px(11.))
        .font_weight(crate::widgets::W600)
        .text_color(fg)
        .hover(move |s| s.opacity(0.85))
        .child(label)
}

/// 模组详情通用的带框可滚动描述容器（微沉底色；仅内容较长时显示右侧滚动条）。
pub(crate) fn scroll_desc_box(
    p: &Palette,
    id: &'static str,
    sb_id: &'static str,
    scroll: &gpui_kit::ScrollHandle,
    max_h: f32,
    text: String,
) -> Div {
    let may_overflow = text.lines().count() > 3
        || text.chars().count() > 110
        || f32::from(scroll.max_offset().y) > 1.0;
    div()
        .relative()
        .w_full()
        .rounded(p.radius_sm())
        .border_1()
        .border_color(p.line)
        .bg(p.bg)
        .child(
            div()
                .id(id)
                .track_scroll(scroll)
                .max_h(px(max_h))
                .overflow_y_scroll()
                .px(px(10.))
                .py(px(7.))
                .when(may_overflow, |el| el.pr(px(18.)))
                .text_size(px(12.))
                .text_color(p.ink2)
                .whitespace_normal()
                .child(text),
        )
        .when(may_overflow, |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .bottom(px(2.))
                    .right(px(2.))
                    .w(px(10.))
                    .child(
                        gpui_kit::base::Scrollbar::new(scroll)
                            .id(sb_id)
                            .axis(gpui_kit::base::ScrollbarAxis::Vertical)
                            .mode(gpui_kit::base::ScrollbarMode::Always)
                            .viewport_from_layout()
                            .styles(|s| {
                                s.track(|t| t.bg(gpui_kit::transparent_black()))
                                    .track_hover(|t| t.bg(gpui_kit::transparent_black()))
                                    .track_active(|t| t.bg(gpui_kit::transparent_black()))
                            }),
                    ),
            )
        })
}

/// 模组管理与模组下载共用的右侧固定检查器面板（320px 宽，标题/收起 + 顶部大图 + 元信息 + 描述 + 扩展区 + 底部操作）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn mod_detail_strip(
    p: &Palette,
    preview: AnyElement,
    title: String,
    meta: String,
    close_id: &'static str,
    close_btn: AnyElement,
    desc_el: Option<AnyElement>,
    extra: Option<AnyElement>,
    actions: AnyElement,
) -> Div {
    v_flex()
        .flex_none()
        .w(px(320.))
        .h_full()
        .min_h_0()
        .gap(px(10.))
        .p(px(12.))
        .rounded(p.radius())
        .border_1()
        .border_color(p.line2)
        .bg(p.panel)
        .child(
            h_flex()
                .flex_none()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14.))
                        .font_weight(crate::widgets::W650)
                        .text_color(p.ink)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(title),
                )
                .child(div().flex_none().id(close_id).child(close_btn)),
        )
        .child(preview)
        .child(
            div()
                .flex_none()
                .w_full()
                .text_size(px(11.5))
                .text_color(p.ink3)
                .child(meta),
        )
        .when_some(desc_el, |el, d| el.child(div().flex_1().min_h_0().w_full().child(d)))
        .when_some(extra, |el, e| el.child(e))
        .child(div().flex_none().w_full().pt(px(4.)).border_t_1().border_color(p.line).child(actions))
}

#[allow(dead_code)]
pub(crate) fn target_card_frame(p: &Palette) -> Div {
    let prism = p.is_prism();
    let mut card = h_flex()
        .w_full()
        .items_center()
        .gap(px(11.))
        .min_h(px(46.))
        .py_2()
        .px(px(if prism { 14. } else { 12. }))
        .rounded(px(if prism { 16. } else { 8. }));
    if prism {
        card = card
            .border_2()
            .border_color(p.line2)
            .bg(p.panel)
            .shadow(crate::widgets::hard_shadow(p, 3.));
    } else {
        card = card.border_1().border_color(p.line).bg(p.panel);
    }
    card
}
pub(crate) fn game_settings_columns() -> Div {
    h_flex()
        .w_full()
        .items_start()
        .gap(px(10.))
        .pt(px(8.))
        .px(px(17.))
        .pb(px(10.))
}
