//! 关于页纯展示组件（桌面端 `pages/about.rs` 与 `web-demo` 共用）。

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, rgb, AnyElement, Div, InteractiveElement as _, ParentElement as _, SharedString,
    Styled as _,
};

use crate::shared_ui;
use crate::theme::Palette;
use crate::widgets;

/// 社交链接条目（静态元数据由各壳传入）。
#[derive(Clone, Copy)]
pub(crate) struct SocialItem<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub icon: &'a str,
    pub color: u32,
}

/// 开源许可条目。
#[derive(Clone, Copy)]
pub(crate) struct LicenseItem<'a> {
    pub name: &'a str,
    #[allow(dead_code)] // 供 gpui-app/web-demo 复用
    pub license: &'a str,
}

/// 品牌卡视图（logo + 标题 + 版本胶囊 + tagline + 操作按钮 + 社交行）。
pub(crate) fn brand_card(
    p: &Palette,
    version: impl Into<SharedString>,
    tagline: impl Into<SharedString>,
    actions: Vec<AnyElement>,
    socials: Vec<AnyElement>,
) -> Div {
    let card = shared_ui::panel(p, 20., 4.)
        .py(px(18.))
        .px(px(20.))
        .overflow_hidden()
        .relative()
        .child(
            div()
                .absolute()
                .top(px(12.))
                .right(px(16.))
                .child(widgets::icon("spark", true, 30.).text_color(p.accent.opacity(0.08))),
        );
    let logo = gpui_kit::img("brand.png").size(px(44.)).flex_none();
    let ver_pill = h_flex()
        .items_center()
        .gap(px(4.))
        .h(px(20.))
        .px(px(7.))
        .rounded(px(5.))
        .border_1()
        .border_color(p.accent.opacity(0.32))
        .bg(p.accent_soft)
        .child(
            div()
                .font_family(widgets::MONO_FONT)
                .text_size(px(11.))
                .font_weight(widgets::W650)
                .text_color(p.accent_text)
                .child(version.into()),
        );
    card.child(
        h_flex()
            .w_full()
            .items_center()
            .gap(px(14.))
            .child(logo)
            .child(
                v_flex()
                    .gap(px(3.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family(widgets::DISPLAY_FONT)
                                    .text_size(px(18.))
                                    .font_weight(widgets::W650)
                                    .text_color(p.ink)
                                    .child("TrovePal Tools"),
                            )
                            .child(ver_pill),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.ink3)
                            .child(tagline.into()),
                    ),
            ),
    )
    .child(h_flex().gap(px(7.)).mt(px(14.)).flex_wrap().children(actions))
    .child(
        h_flex()
            .gap(px(7.))
            .mt(px(14.))
            .pt(px(12.))
            .border_t_1()
            .border_color(p.line)
            .flex_wrap()
            .children(socials),
    )
}

/// 单个社交链接胶囊（外框、图标与外链箭头完全一致；点击行为由调用方绑定）。
pub(crate) fn social_pill(p: &Palette, item: SocialItem<'_>, interactive: bool) -> gpui_kit::Stateful<Div> {
    let el = div()
        .id(SharedString::from(format!("social-{}", item.id)))
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(10.))
        .rounded(p.radius_sm())
        .bg(p.bg)
        .border_1()
        .border_color(p.line)
        .text_color(p.ink2)
        .child(widgets::icon(item.icon, false, 15.).text_color(rgb(item.color)))
        .child(div().text_size(px(11.5)).child(item.label.to_owned()))
        .child(widgets::icon("external", false, 10.).text_color(p.ink3));
    if interactive {
        el.cursor_pointer()
            .hover(move |s| s.bg(p.hover).border_color(p.line2).text_color(p.ink))
    } else {
        el
    }
}

/// 应用自更新卡容器（左缘色条 + 标题状态行 + 更新渠道行 + 可选进度条）。
pub(crate) fn update_card(
    p: &Palette,
    title: impl Into<SharedString>,
    status_line: impl Into<SharedString>,
    tone_color: gpui_kit::Hsla,
    actions: Div,
    channel_row: Div,
    progress_pct: Option<f64>,
) -> Div {
    shared_ui::panel(p, 16., 3.)
        .py(px(14.))
        .px(px(16.))
        .relative()
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(2.))
                .bg(tone_color.opacity(0.85)),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(widgets::W650)
                                .text_color(p.ink)
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(tone_color)
                                .child(status_line.into()),
                        ),
                )
                .child(actions),
        )
        .child(channel_row)
        .when_some(progress_pct, |card, pct| {
            card.child(widgets::progress(p, pct).mt(px(10.)))
        })
}

/// 更新渠道切换按钮样式（桌面端与网页演示共用）。
pub(crate) fn channel_chip(
    p: &Palette,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
) -> gpui_kit::Stateful<Div> {
    let hover_bg = p.hover;
    let hover_border = p.line2;
    let hover_ink = p.ink;
    div()
        .id(id.into())
        .cursor_pointer()
        .h(px(22.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(11.))
        .border_1()
        .border_color(if active { p.accent.opacity(0.5) } else { p.line })
        .bg(if active { p.accent_soft } else { p.bg })
        .text_color(if active { p.accent_text } else { p.ink2 })
        .hover(move |s| {
            if active {
                s
            } else {
                s.bg(hover_bg).border_color(hover_border).text_color(hover_ink)
            }
        })
        .child(label.into())
}

/// 更新渠道行框架（标签 + 渠道按钮 + 右侧链接）。
pub(crate) fn channel_row(
    p: &Palette,
    label: impl Into<SharedString>,
    chips: Vec<AnyElement>,
    trailing: AnyElement,
) -> Div {
    h_flex()
        .mt(px(10.))
        .pt(px(10.))
        .border_t_1()
        .border_color(p.line)
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(p.ink3)
                .mr(px(2.))
                .child(label.into()),
        )
        .children(chips)
        .child(div().flex_1())
        .child(trailing)
}

/// 开源许可卡（标题 + 副标题 + 说明 + 3 列网格 + 页脚 + 隐私说明）。
pub(crate) fn licenses_card(
    p: &Palette,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    grid: Div,
    footer: impl Into<SharedString>,
    privacy: impl Into<SharedString>,
) -> Div {
    shared_ui::panel(p, 20., 4.)
        .py(px(12.))
        .px(px(14.))
        .child(
            div()
                .text_size(px(14.5))
                .font_weight(widgets::W650)
                .text_color(p.ink)
                .child(title.into()),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(p.ink3)
                .mt(px(2.))
                .child(subtitle.into()),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(p.ink2)
                .mt(px(6.))
                .child(desc.into()),
        )
        .child(grid)
        .child(
            div()
                .text_size(px(11.))
                .text_color(p.ink3)
                .mt(px(10.))
                .child(footer.into()),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(p.ink3)
                .mt(px(6.))
                .child(privacy.into()),
        )
}

/// 开源许可 3 列网格单元格样式。
pub(crate) fn license_cell(p: &Palette, item: LicenseItem<'_>, interactive: bool) -> (Div, gpui_kit::Stateful<Div>) {
    let mut name_el = div()
        .id(SharedString::from(format!("lic-{}", item.name)))
        .text_size(px(12.))
        .font_weight(widgets::W600)
        .text_color(p.accent_text)
        .whitespace_nowrap()
        .child(item.name.to_owned());
    if interactive {
        name_el = name_el.cursor_pointer().hover(|s| s.underline());
    }
    let row = h_flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .py(px(4.));
    (row, name_el)
}
