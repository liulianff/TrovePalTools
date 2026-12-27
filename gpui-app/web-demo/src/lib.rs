//! Browser shell. Only presentation modules are shared with the desktop binary.
#[path = "../../crates/app/src/assets.rs"]
mod assets;
#[path = "../../crates/app/src/shared_ui.rs"]
mod shared_ui;
#[allow(dead_code)]
#[path = "../../crates/app/src/theme.rs"]
mod theme;
#[allow(dead_code)]
#[path = "../../crates/app/src/views/mod.rs"]
mod views;
#[allow(dead_code)]
#[path = "../../crates/app/src/widgets.rs"]
mod widgets;

mod demo_pages;
mod desktop_views;
mod mod_dialogs;
#[allow(dead_code)]
#[path = "../../crates/app/src/overlay.rs"]
mod overlay;
use demo_pages::{Page, Workflow};
use mod_dialogs::{Dialog, Library};

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use theme::{Palette, Skin};
use wasm_bindgen::{closure::Closure, prelude::wasm_bindgen, JsValue};

struct Sample {
    id: &'static str,
    title: &'static str,
    name: &'static str,
    tag: &'static str,
    version: &'static str,
}

const MODS: &[Sample] = &[
    Sample {
        id: "map",
        title: "水晶地图",
        name: "Crystal Map",
        tag: "texture",
        version: "2026-11-10",
    },
    Sample {
        id: "loot",
        title: "拾取提示",
        name: "Loot Tracker",
        tag: "ui",
        version: "2026-11-12",
    },
    Sample {
        id: "hud",
        title: "简洁界面",
        name: "Minimal HUD",
        tag: "ui",
        version: "2026-11-18",
    },
    Sample {
        id: "effects",
        title: "柔光特效",
        name: "Soft Glow",
        tag: "effect",
        version: "2026-11-22",
    },
    Sample {
        id: "mount",
        title: "月光坐骑",
        name: "Moonlight Mount",
        tag: "model",
        version: "2026-11-24",
    },
    Sample {
        id: "preset",
        title: "轻量预设",
        name: "Lightweight Preset",
        tag: "preset",
        version: "2026-11-25",
    },
    Sample {
        id: "type",
        title: "清晰字体",
        name: "Clear Text",
        tag: "font",
        version: "2026-11-26",
    },
    Sample {
        id: "sound",
        title: "柔和音效",
        name: "Soft Chime",
        tag: "audio",
        version: "2026-11-28",
    },
];

// Catalog entries have distinct IDs from the eight preinstalled samples.
const CATALOG: &[(Sample, u32)] = &[
    (
        Sample {
            id: "atlas",
            title: "星界图集",
            name: "Astral Atlas",
            tag: "texture",
            version: "2026-12-01",
        },
        3800,
    ),
    (
        Sample {
            id: "lunar-hud",
            title: "月影界面",
            name: "Lunar HUD",
            tag: "ui",
            version: "2026-12-03",
        },
        1200,
    ),
];

fn samples() -> impl Iterator<Item = &'static Sample> {
    MODS.iter().chain(CATALOG.iter().map(|(sample, _)| sample))
}

struct ModDemo {
    mods_scroll: ScrollHandle,
    search: Entity<InputState>,
    catalog_search: Entity<InputState>,
    _catalog_subscription: Subscription,
    libraries: [Library; 3],
    demo_focus: FocusHandle,
    dialog: Option<Dialog>,
    focus_dialog: bool,
    filter: &'static str,
    tag: &'static str,
    target: &'static str,
    sort: &'static str,
    sort_desc: bool,
    conflict_only: bool,
    updates_only: bool,
    import_notice: bool,
    page: Page,
    english: bool,
    work: Workflow,
    detail: Option<&'static str>,
    dark: bool,
    skin: Skin,
    _subscription: Subscription,
}

impl ModDemo {
    fn new(window: &mut Window, dark: bool, cx: &mut Context<Self>) -> Self {
        let english = initial_english();
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if english {
                "Search mods"
            } else {
                "搜索模组"
            })
        });
        let subscription = cx.subscribe_in(&search, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let catalog_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if english {
                "Search the sample catalog"
            } else {
                "搜索在线模组"
            })
        });
        let catalog_subscription =
            cx.subscribe_in(&catalog_search, window, |_, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        Self {
            mods_scroll: ScrollHandle::new(),
            search,
            catalog_search,
            _catalog_subscription: catalog_subscription,
            libraries: Default::default(),
            demo_focus: cx.focus_handle(),
            dialog: None,
            focus_dialog: false,
            filter: "all",
            tag: "all",
            target: "SteamLive",
            sort: "name",
            sort_desc: false,
            conflict_only: false,
            updates_only: false,
            import_notice: false,
            page: Page::parse(&initial_page()),
            english,
            work: Default::default(),
            detail: None,
            dark,
            skin: Skin::Refined,
            _subscription: subscription,
        }
    }

    fn sidebar(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let header = h_flex()
            .items_center()
            .gap(px(9.))
            .px(px(6.))
            .py(px(4.))
            .child(gpui_kit::img("brand.png").size(px(28.)).flex_none())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .child(self.word("在线演示", "Browser demo")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.ink3)
                            .child(self.word("仅内存模拟", "Memory only")),
                    ),
            );
        let nav = v_flex()
            .gap(px(2.))
            .child(shared_ui::nav_group_label(p, self.word("首页", "Home")))
            .child(
                shared_ui::nav_entry(
                    p,
                    0,
                    "main",
                    "refresh",
                    self.word("汉化更新", "Translations").into(),
                    self.word("当前 v3.6.4", "Current v3.6.4").to_owned(),
                    "Ctrl+1",
                    self.page == Page::Main,
                    0,
                    false,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    window.blur(cx);
                    this.go(Page::Main, cx);
                })),
            )
            .child(
                shared_ui::nav_entry(
                    p,
                    4,
                    "launch",
                    "spark",
                    self.word("启动加速", "Launch & network").into(),
                    self.word("选择目标并启动", "Choose a sample target")
                        .to_owned(),
                    "",
                    self.page == Page::Launch,
                    0,
                    false,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    window.blur(cx);
                    this.go(Page::Launch, cx);
                })),
            )
            .child(shared_ui::nav_group_label(p, self.word("模组", "Mods")))
            .child(
                shared_ui::nav_entry(
                    p,
                    1,
                    "mods",
                    "mods",
                    self.word("模组管理", "Mod manager").into(),
                    format!(
                        "{} {}",
                        self.library().total(),
                        self.word("个示例模组", "sample mods")
                    ),
                    "Ctrl+2",
                    self.page == Page::Mods,
                    self.library().total(),
                    false,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    window.blur(cx);
                    this.go(Page::Mods, cx);
                })),
            )
            .child(
                shared_ui::nav_entry(
                    p,
                    2,
                    "online",
                    "download",
                    self.word("模组下载", "Mod downloads").into(),
                    self.word("浏览示例目录", "Browse the sample catalog")
                        .to_owned(),
                    "Ctrl+5",
                    self.page == Page::Online,
                    0,
                    false,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    window.blur(cx);
                    this.go(Page::Online, cx);
                })),
            )
            .child(shared_ui::nav_group_label(p, self.word("工具", "Tools")))
            .child(
                shared_ui::nav_entry(
                    p,
                    5,
                    "swf",
                    "folder",
                    self.word("SWF 工具", "SWF Tools").into(),
                    self.word("桌面端专用", "Desktop only").to_owned(),
                    "",
                    false,
                    0,
                    false,
                )
                .opacity(0.6)
                .child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(p.accent.opacity(0.32))
                        .bg(p.accent_soft)
                        .text_size(px(10.))
                        .font_weight(widgets::W600)
                        .text_color(p.accent_text)
                        .child(self.word("测试", "Beta")),
                ),
            );
        shared_ui::sidebar(p, header)
            .child(nav)
            .child(div().flex_1())
            .child(
                shared_ui::sidebar_footer(p)
                    .child(
                        shared_ui::foot_entry(
                            p,
                            "nav-settings",
                            "gear",
                            self.word("设置", "Settings").into(),
                            "Ctrl+3",
                            self.page == Page::Settings,
                            false,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.blur(cx);
                            this.go(Page::Settings, cx);
                        })),
                    )
                    .child(
                        shared_ui::foot_entry(
                            p,
                            "foot-feedback",
                            "infoCircle",
                            self.word("问题反馈", "Feedback").into(),
                            "",
                            false,
                            false,
                        )
                        .opacity(0.6),
                    )
                    .child(
                        shared_ui::foot_entry(
                            p,
                            "foot-about",
                            "info",
                            self.word("关于", "About").into(),
                            "",
                            self.page == Page::About,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.go(Page::About, cx))),
                    ),
            )
    }

    fn flip_theme(&mut self, cx: &mut Context<Self>) {
        self.dark = !self.dark;
        theme::apply_prefs(cx, &theme::current_prefs(), self.dark);
        cx.notify();
    }

    fn titlebar(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let (_, _, zh, en) = self.page.nav();
        let target_label = match self.work.install_target {
            "SteamPTS" => "Steam PTS",
            "GlyphLive" => "Glyph Live",
            _ => "Steam Live",
        };
        let target_pill = h_flex()
            .id("title-target-switch")
            .items_center()
            .gap(px(5.))
            .h(px(24.))
            .px(px(8.))
            .rounded(p.radius_sm())
            .border_1()
            .border_color(p.line2)
            .bg(p.panel)
            .cursor_pointer()
            .hover({
                let accent = p.accent;
                let ink = p.ink;
                move |s| s.border_color(accent).text_color(ink)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let next = match this.work.install_target {
                    "SteamLive" => "SteamPTS",
                    "SteamPTS" => "GlyphLive",
                    _ => "SteamLive",
                };
                if this.page == Page::Main && this.work.install_target != next {
                    this.work.status = demo_pages::Status::Idle;
                }
                this.work.install_target = next;
                this.target = next;
                cx.notify();
            }))
            .child(widgets::icon("target", true, 12.).text_color(p.accent_text))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(widgets::W600)
                    .text_color(p.ink2)
                    .whitespace_nowrap()
                    .child(target_label),
            )
            .child(widgets::icon("chevDown", true, 12.).text_color(p.ink3));
        shared_ui::titlebar_frame(p)
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(shared_ui::titlebar_brand(p, self.word(zh, en).into()))
                    .child(target_pill),
            )
            .child(div().flex_1())
            .child(widgets::icon_button(
                p,
                "title-theme",
                if self.dark { "moon" } else { "sun" },
                self.word("切换主题", "Switch theme"),
                false,
                |this, _, cx| this.flip_theme(cx),
                cx,
            ))
    }

    fn statusbar(&self, p: &Palette) -> Div {
        if self.page == Page::Main {
            let (label, color) = self.translation_state(p);
            return shared_ui::statusbar_frame(p)
                .child(div().size(px(5.)).rounded_full().bg(color))
                .child(if self.translation_latest() {
                    self.word("汉化已是最新版本", "Translation up to date")
                } else {
                    label
                })
                .child(div().w(px(1.)).h(px(11.)).bg(p.line2))
                .child(format!(
                    "{} {}",
                    self.word("上次检查", "Last checked"),
                    self.work.checked_at
                ))
                .child(div().flex_1())
                .child(widgets::icon("infoCircle", !p.is_prism(), 12.).text_color(p.ink3))
                .child(self.word("在线演示 · v1.2.0", "Demo · v1.2.0"));
        }
        shared_ui::statusbar_frame(p)
            .child(
                div()
                    .size(px(if p.is_prism() { 8. } else { 5. }))
                    .rounded_full()
                    .bg(p.good),
            )
            .child(self.word(
                "在线演示 · 仅使用示例数据",
                "Browser demo · sample data only",
            ))
            .child(div().flex_1())
            .child("GPUI WASM")
    }

    fn has_conflict(&self) -> bool {
        self.library().enabled.contains("map") && self.library().enabled.contains("hud")
    }

    fn mod_visible(&self, sample: &Sample, query: &str) -> bool {
        let enabled = self.library().enabled.contains(sample.id);
        self.library().contains(sample.id)
            && (!self.conflict_only || self.sample_conflict(sample.id))
            && (!self.updates_only || sample.id == "loot")
            && (self.tag == "all" || sample.tag == self.tag)
            && (self.filter != "on" || enabled)
            && (self.filter != "off" || !enabled)
            && (sample.title.contains(query) || sample.name.to_lowercase().contains(query))
    }

    fn announce(&self, cx: &Context<Self>) {
        let (key, _, zh, en) = self.page.nav();
        let label = self.word(zh, en);
        let details = match self.page {
            Page::Mods => {
                let query = self.search.read(cx).value().trim().to_lowercase();
                let visible = samples()
                    .filter(|sample| self.mod_visible(sample, &query))
                    .count();
                let mut summary = format!(
                    "{} {visible}/{} · {} {}",
                    self.word("显示", "Showing"),
                    self.library().total(),
                    self.word("已启用", "Enabled"),
                    self.library().enabled.len(),
                );
                summary.push_str(&format!(" · {} · {}", self.target, self.sort));
                if let Some(id) = self.detail {
                    summary.push_str(&format!(
                        " · {}: {id}",
                        self.word("冲突详情", "Conflict details")
                    ));
                    if self.has_conflict() {
                        summary.push_str(self.word(" · 存在冲突", " · Conflict"));
                    }
                }
                if let Some(dialog) = self.dialog_summary(cx) {
                    summary.push_str(&format!(" · {}", dialog));
                }
                summary
            }
            Page::Settings => format!(
                "{} · {} · {} · {}",
                self.skin.as_str(),
                if self.dark {
                    self.word("深色", "Dark")
                } else {
                    self.word("浅色", "Light")
                },
                if self.work.reduced_motion {
                    self.word("减少动画", "Reduced motion")
                } else {
                    ""
                },
                self.work.settings_tab,
            ),
            Page::Online if self.work.online_empty => {
                self.word("目录为空", "The catalog is empty").into()
            }
            Page::Online => format!(
                "{} · {} {}",
                self.status_label(),
                self.word("显示", "Showing"),
                self.catalog_indices(cx).len()
            ),
            Page::Main => format!(
                "{} · {} · {} · {} {}",
                self.status_label(),
                self.work.install_target,
                self.game().language,
                self.word("游戏字体", "Game font"),
                self.game().font + 1
            ),
            Page::Launch => format!("{} · {}", self.launch_choice(), self.status_label()),
            _ => self.status_label().to_string(),
        };
        demo_summary(key, &format!("{label}: {details}"));
    }

    fn sample_conflict(&self, id: &str) -> bool {
        Self::conflict_peer(id).is_some_and(|peer| self.library().contains(peer))
    }

    fn tag_name(&self, tag: &str) -> &'static str {
        match tag {
            "ui" => self.word("图形界面", "UI"),
            "model" => self.word("模型", "Models"),
            "effect" => self.word("特效", "Effects"),
            "texture" => self.word("贴图", "Textures"),
            "font" => self.word("字体", "Fonts"),
            "audio" => self.word("音频", "Audio"),
            "preset" => self.word("预设", "Presets"),
            _ => self.word("全部", "All"),
        }
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter = "all";
        self.tag = "all";
        self.conflict_only = false;
        self.updates_only = false;
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn mods(&self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let count = self.library().enabled.len();
        let header = shared_ui::page_header_with_actions(
            p,
            self.word("模组管理", "Mod manager").into(),
            self.word(
                "冲突 · 启禁 · 配置 · 备份，拖入 .tmod / .cfg / 压缩包安装（网页仅模拟）",
                "Conflicts · toggles · config · backups; sample data only.",
            )
            .into(),
            "mods",
            Some(
                h_flex()
                    .gap(px(7.))
                    .items_center()
                    .child(widgets::segmented(
                        p,
                        "mods-view-mode",
                        vec![
                            widgets::seg_opt("list", self.word("列表", "List")),
                            widgets::seg_opt("grid", self.word("网格", "Grid")),
                        ],
                        if self.work.mods_grid { "grid" } else { "list" },
                        false,
                        |this, id, _, cx| {
                            this.work.mods_grid = id == "grid";
                            cx.notify();
                        },
                        cx,
                    ))
                    .child(
                        widgets::button("mods-import-btn")
                            .primary()
                            .icon("upload")
                            .label(self.word("导入模组", "Import mod"))
                            .disabled(true)
                            .render(p),
                    )
                    .child(
                        widgets::button("cfg-manager")
                            .icon("gear")
                            .label(self.word("模组配置", "Mod settings"))
                            .render(p)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_dialog(Dialog::Manager, window, cx);
                            })),
                    )
                    .child(
                        widgets::button("open-dir")
                            .icon("folder")
                            .label(self.word("打开目录", "Open folder"))
                            .disabled(true)
                            .render(p),
                    )
                    .into_any_element(),
            ),
        );

        let status_opts = vec![
            widgets::seg_opt("all", self.word("全部状态", "All statuses")),
            widgets::seg_opt("on", format!("{} {count}", self.word("已启用", "Enabled"))),
            widgets::seg_opt(
                "off",
                format!(
                    "{} {}",
                    self.word("已禁用", "Disabled"),
                    self.library().total() - count
                ),
            ),
        ];
        let status = widgets::segmented(
            p,
            "mod-status",
            status_opts,
            self.filter,
            true,
            |this, id, _, cx| {
                this.filter = id;
                cx.notify();
            },
            cx,
        );
        let sort = widgets::segmented(
            p,
            "mod-sort",
            vec![
                widgets::seg_opt("name", self.word("名称", "Name")),
                widgets::seg_opt("date", self.word("时间", "Date")),
            ],
            self.sort,
            true,
            |this, id, _, cx| {
                this.sort_desc = this.sort == id && !this.sort_desc;
                this.sort = id;
                cx.notify();
            },
            cx,
        );
        let search = widgets::input_shell(
            p,
            widgets::input_focused(self.search.clone(), cx, window),
            Input::new(&self.search)
                .cleanable(true)
                .focus_bordered(false),
        );
        let controls = h_flex()
            .items_center()
            .gap(px(7.))
            .flex_1()
            .child(status)
            .child(
                shared_ui::mods_chip(
                    p,
                    "conflict-filter".into(),
                    self.word("冲突", "Conflicts").into(),
                    self.conflict_only,
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.conflict_only = !this.conflict_only;
                    cx.notify();
                })),
            )
            .child(
                shared_ui::mods_chip(
                    p,
                    "update-filter".into(),
                    self.word("有更新", "Updates").into(),
                    self.updates_only,
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.updates_only = !this.updates_only;
                    cx.notify();
                })),
            )
            .child(div().flex_1())
            .child(sort)
            .child(widgets::icon_button(
                p,
                "refresh-mods",
                "refresh",
                self.word("重置示例模组", "Reset sample mods"),
                false,
                |this, window, cx| {
                    *this.library_mut() = Library::default();
                    this.dialog = None;
                    this.detail = None;
                    this.import_notice = false;
                    this.clear_filters(window, cx);
                },
                cx,
            ));
        let tags = h_flex().w_full().flex_wrap().gap(px(5.)).children(
            [
                "all", "ui", "model", "effect", "texture", "font", "audio", "preset",
            ]
            .into_iter()
            .map(|tag| {
                shared_ui::mods_chip(
                    p,
                    tag.into(),
                    self.tag_name(tag).into(),
                    self.tag == tag,
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tag = if this.tag == tag { "all" } else { tag };
                    cx.notify();
                }))
            }),
        );
        let toolbar = shared_ui::mods_toolbar(p)
            .child(shared_ui::mods_toolbar_row(
                search.into_any_element(),
                controls.into_any_element(),
            ))
            .child(tags);
        let mut visible = samples()
            .filter(|m| self.mod_visible(m, &query))
            .collect::<Vec<_>>();
        if self.sort == "date" {
            visible.sort_by_key(|m| m.version);
        } else {
            visible.sort_by_key(|m| if self.english { m.name } else { m.title });
        }
        if self.sort_desc {
            visible.reverse();
        }
        let count_bar = shared_ui::mods_list_count(
            p,
            if visible.len() == self.library().total() {
                format!("{} {}", self.word("共", "Total"), self.library().total())
            } else {
                format!(
                    "{} {} / {}",
                    self.word("显示", "Showing"),
                    visible.len(),
                    self.library().total()
                )
            },
        )
        .when(
            !query.is_empty()
                || self.filter != "all"
                || self.tag != "all"
                || self.conflict_only
                || self.updates_only,
            |el| {
                el.child(widgets::link(
                    p,
                    "clear-mod-filters",
                    self.word("清除筛选", "Clear filters"),
                    false,
                    |this, window, cx| this.clear_filters(window, cx),
                    cx,
                ))
            },
        );
        let mut rows = v_flex()
            .id("sample-rows")
            .track_scroll(&self.mods_scroll)
            .mr(px(14.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if visible.is_empty() {
            rows = rows.child(widgets::empty_state(
                p,
                "search",
                self.word("没有匹配的模组", "No matching mods"),
                self.word(
                    "请调整搜索词或筛选条件。",
                    "Try adjusting the search or filters.",
                ),
                None,
            ));
        }
        for sample in visible {
            let id = sample.id;
            let enabled = self.library().enabled.contains(id);
            let details = self.detail == Some(id);
            let has_conflicts = self.sample_conflict(id);
            let conflict_ink = if !details {
                p.bad_text
            } else if self.dark {
                p.panel
            } else {
                white()
            };
            let thumb = shared_ui::mod_thumb(p, SharedString::from(format!("thumb-{id}")).into())
                .child(shared_ui::mod_thumb_placeholder(
                    p,
                    if self.english {
                        sample.name
                    } else {
                        sample.title
                    },
                ));
            let toggle = widgets::toggle(
                p,
                SharedString::from(format!("switch-{id}")),
                enabled,
                false,
                true,
                move |this, on, cx| {
                    // The shared switch callback has no Window. Render moves focus to the
                    // modal before drawing, while the operation remains pending here.
                    this.request_toggle(id, on, cx);
                },
                cx,
            );
            let row = shared_ui::mod_row(p, id.into(), enabled, has_conflicts, details, 66.)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.detail = if this.detail == Some(id) {
                        None
                    } else {
                        Some(id)
                    };
                    cx.notify();
                }))
                .justify_center()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(12.))
                        .child(thumb)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(4.))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .font_weight(widgets::W600)
                                                .text_color(p.ink)
                                                .child(if self.english {
                                                    sample.name
                                                } else {
                                                    sample.title
                                                }),
                                        )
                                        .child(
                                            shared_ui::mod_tag_pill(
                                                p,
                                                SharedString::from(format!("row-tag-{id}")),
                                                self.tag_name(sample.tag).to_owned(),
                                                self.tag == sample.tag,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.tag = if this.tag == sample.tag {
                                                    "all"
                                                } else {
                                                    sample.tag
                                                };
                                                cx.notify();
                                            })),
                                        )
                                        .when(has_conflicts, |el| {
                                            el.child(
                                                h_flex()
                                                    .id(SharedString::from(format!(
                                                        "row-conflict-{id}"
                                                    )))
                                                    .items_center()
                                                    .gap(px(4.))
                                                    .px(px(6.))
                                                    .h(px(22.))
                                                    .rounded(px(5.))
                                                    .cursor_pointer()
                                                    .text_color(conflict_ink)
                                                    .text_size(px(11.))
                                                    .border_1()
                                                    .border_color(p.bad)
                                                    .when(details, |el| el.bg(p.bad))
                                                    .hover(|s| s.opacity(0.85))
                                                    .child(
                                                        widgets::icon("warn", !p.is_prism(), 11.)
                                                            .text_color(conflict_ink),
                                                    )
                                                    .child(self.word("1 个冲突", "1 conflict"))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.detail = if this.detail == Some(id)
                                                            {
                                                                None
                                                            } else {
                                                                Some(id)
                                                            };
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .px(px(8.))
                                                .h(px(22.))
                                                .flex()
                                                .items_center()
                                                .rounded(px(11.))
                                                .border_1()
                                                .border_color(p.line2)
                                                .text_size(px(11.5))
                                                .text_color(p.ink2)
                                                .child("TrovePal"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(p.ink3)
                                                .child(format!("· {}", sample.version)),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(6.))
                                .flex_none()
                                .when(sample.tag == "ui", |el| {
                                    el.child(widgets::icon_button(
                                        p,
                                        SharedString::from(format!("details-{id}")),
                                        "gear",
                                        self.word("模组配置", "Mod config"),
                                        false,
                                        move |this, window, cx| {
                                            this.open_config(id, window, cx)
                                        },
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .h(px(24.))
                                            .px(px(7.))
                                            .rounded(px(5.))
                                            .border_1()
                                            .border_color(p.sky.opacity(0.45))
                                            .bg(p.sky.opacity(0.10))
                                            .text_size(px(10.5))
                                            .font_weight(widgets::W650)
                                            .text_color(p.sky_text)
                                            .child("SWF"),
                                    )
                                })
                                .child(
                                    div()
                                        .id(SharedString::from(format!("delete-{id}")))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(26.))
                                        .rounded(px(5.))
                                        .border_1()
                                        .border_color(p.bad.opacity(0.32))
                                        .bg(p.bad.opacity(0.08))
                                        .hover(|s| s.opacity(0.85))
                                        .child(widgets::icon("trash", true, 13.).text_color(p.bad_text))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_dialog(Dialog::Delete(id), window, cx)
                                        })),
                                )
                                .child(toggle),
                        ),
                );
            rows = rows.child(row);
        }
        let mods_list_el = shared_ui::mods_list_frame(p).child(count_bar).child(
            v_flex().relative().flex_1().min_h_0().child(rows).child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(14.))
                    .child(
                        gpui_kit::base::Scrollbar::new(&self.mods_scroll)
                            .id("mod-rows-sb")
                            .axis(gpui_kit::base::ScrollbarAxis::Vertical)
                            .mode(gpui_kit::base::ScrollbarMode::Always)
                            .viewport_from_layout()
                            .styles(|s| {
                                s.track(|t| t.bg(gpui_kit::transparent_black()))
                                    .track_hover(|t| t.bg(gpui_kit::transparent_black()))
                                    .track_active(|t| t.bg(gpui_kit::transparent_black()))
                            }),
                    ),
            ),
        );
        let mods_inspector = self.detail.and_then(|sel_id| {
            let sample = samples().find(|s| s.id == sel_id)?;
            let title = self.word(sample.title, sample.name).to_owned();
            let preview = div()
                .w_full()
                .h(px(160.))
                .rounded(p.radius_sm())
                .border_1()
                .border_color(p.line)
                .bg(p.panel2)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(42.))
                .text_color(p.ink3)
                .child(title.chars().next().unwrap_or_default().to_string())
                .into_any_element();
            let meta = format!(
                "TrovePal · {} · {}",
                self.tag_name(sample.tag),
                sample.version
            );
            let desc_text = if self.sample_conflict(sel_id) {
                format!(
                    "{}: {}",
                    self.word("存在资源冲突，关联模组", "Asset overlap with"),
                    Self::conflict_peer(sel_id)
                        .map(|peer| self.sample_label(peer))
                        .unwrap_or_default()
                )
            } else {
                self.word(
                    "这是一个示例模组，用于演示右侧检查器面板、启用切换、配置与删除流程。",
                    "A sample mod demonstrating the inspector panel, toggle, config, and delete flows.",
                )
                .to_owned()
            };
            let desc_el = shared_ui::scroll_desc_box(
                p,
                "mods-desc-scroll",
                "mods-desc-sb",
                &self.work.mods_desc_scroll,
                110.,
                desc_text,
            )
            .into_any_element();
            let close_btn = div()
                .id("mods-detail-close")
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(p.ink3)
                .hover(|s| s.text_color(p.ink))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.detail = None;
                    cx.notify();
                }))
                .child(format!("{} ×", self.word("收起", "Close")))
                .into_any_element();
            let del_id = sample.id;
            let actions = h_flex()
                .w_full()
                .justify_end()
                .child(
                    widgets::button("mods-inspector-delete")
                        .small()
                        .danger()
                        .icon("trash")
                        .label(self.word("删除...", "Delete..."))
                        .render(p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_dialog(Dialog::Delete(del_id), window, cx)
                        })),
                )
                .into_any_element();
            Some(shared_ui::mod_detail_strip(
                p,
                preview,
                title,
                meta,
                "mods-close-wrap",
                close_btn,
                Some(desc_el),
                None,
                actions,
            ))
        });
        shared_ui::mods_page_frame(p)
            .child(header)
            .child(toolbar)
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .gap(px(10.))
                    .child(v_flex().flex_1().min_w_0().min_h_0().h_full().child(mods_list_el))
                    .when_some(mods_inspector, |el, panel| el.child(panel)),
            )
            .when(self.library().last_toggle.is_some(), |body| {
                body.child(
                    h_flex().justify_end().child(
                        widgets::button("undo")
                            .label(self.word("撤销上次切换", "Undo last toggle"))
                            .small()
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let lib = this.library_mut();
                                if let Some((id, on)) = lib.last_toggle.take() {
                                    if on {
                                        lib.enabled.insert(id);
                                    } else {
                                        lib.enabled.remove(id);
                                    }
                                    cx.notify();
                                }
                            })),
                    ),
                )
            })
    }
}

impl Render for ModDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_dialog) && self.dialog.is_some() {
            window.focus(&self.demo_focus, cx);
        }
        self.announce(cx);
        let p = theme::palette(self.skin, self.dark);
        let content = match self.page {
            Page::Mods => self.mods(&p, window, cx).into_any_element(),
            Page::Online => self.catalog_content(&p, window, cx),
            page => {
                let inner = match page {
                    Page::Main => self.home_content(&p, cx),
                    Page::Settings => self.settings_content(&p, cx),
                    Page::Launch => self.launch_content(&p, cx),
                    Page::About => self.about_content(&p, cx),
                    _ => unreachable!(),
                };
                let id = page.nav().0;
                shared_ui::page_scroll_frame(&p, id)
                    .child(div().flex_none().child(self.content_header(&p, cx)))
                    .child(inner.flex_none())
                    .child(div().h_2())
                    .into_any_element()
            }
        };
        shared_ui::app_chrome(
            &p,
            p.bg,
            p.ink,
            self.titlebar(&p, cx),
            self.sidebar(&p, cx),
            div().flex_1().min_w_0().min_h_0().child(content),
            self.statusbar(&p),
        )
        .id("demo-app")
        .relative()
        .track_focus(&self.demo_focus)
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" && this.dialog.is_some() {
                cx.stop_propagation();
                this.close_dialog(cx);
            }
        }))
        .children(self.render_dialog(&p, cx))
        .font_family(widgets::UI_FONT)
        .text_size(px(13.5))
        .into_any_element()
    }
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = trovepalDemoReady)]
    fn demo_ready();
    #[wasm_bindgen(js_name = trovepalCheckTime)]
    fn check_time() -> String;
    #[wasm_bindgen(js_name = trovepalDemoSummary)]
    fn demo_summary(page: &str, summary: &str);
    #[wasm_bindgen(js_name = trovepalInitialDark)]
    fn initial_dark() -> bool;
    #[wasm_bindgen(js_name = trovepalInitialPage)]
    fn initial_page() -> String;
    #[wasm_bindgen(js_name = trovepalInitialEnglish)]
    fn initial_english() -> bool;
    #[wasm_bindgen(js_name = trovepalInitialPrism)]
    fn initial_prism() -> bool;
    #[wasm_bindgen(js_name = trovepalSetNavigator)]
    fn set_navigator(callback: JsValue);
}

#[wasm_bindgen(start)]
pub fn start() {
    platform::web_init();
    Application::with_platform(std::rc::Rc::new(
        web::WebPlatform::new_with_backend_and_font_fallback(
            false,
            web::WebBackendPreference::Auto,
            web::CanvasFontFallback::EmojiAndCjk,
        ),
    ))
    .with_assets(assets::AppAssets)
    .run(|cx| {
        cx.text_system()
            .add_fonts(vec![std::borrow::Cow::Borrowed(include_bytes!(
                "../NotoSans-UI.ttf"
            ))])
            .expect("Noto Sans");
        gpui_kit::init(cx);
        let dark = initial_dark();
        theme::apply_prefs(cx, &theme::current_prefs(), dark);
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            window.on_next_frame(|_, _| demo_ready());
            let view = cx.new(|cx| ModDemo::new(window, dark, cx));
            let weak = view.downgrade();
            let mut app = cx.to_async();
            let navigate = Closure::<dyn FnMut(String)>::new(move |page: String| {
                let _ = weak.update(&mut app, |demo, cx| demo.go(Page::parse(&page), cx));
            });
            set_navigator(navigate.into_js_value());
            view
        })
        .detach();
    });
}
