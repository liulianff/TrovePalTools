//! 主题系统：对齐前端 Monolith（Obsidian 暗色 / Frost 亮色中性表面）并支持自定义。
//!
//! - 已移除 Prism 贴纸风，统一为单一克制的细线桌面语言；
//! - 内置与前端 `web/src/styles/global.css` 一致的 6 套配色方案
//!   （Forge 熔金 / Vein 青矿 / Hematite 赤铁 / Steel 寒钢 / Basalt 玄岩 / Patina 铜绿）
//!   以及 `Custom` 自定义强调色（支持 `#RRGGBB`）；
//! - 支持自定义圆角档位（锐利 / 标准 / 柔和）与字号缩放（紧凑 / 标准 / 宽松）；
//! - 偏好持久化到 `%LOCALAPPDATA%\TrovePalTools\gpui-ui.json`。

use std::sync::{LazyLock, RwLock};
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{Hsla, Pixels, px};

/// 保留单一皮肤枚举以兼容既有调用点。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Skin {
    #[default]
    Refined,
}

impl Skin {
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        "refined"
    }

    #[allow(dead_code)]
    pub fn parse(_s: &str) -> Self {
        Skin::Refined
    }
}

/// 与前端 `data-scheme` 对齐的配色方案 + 自定义强调色。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AccentScheme {
    #[default]
    Forge,
    Vein,
    Hematite,
    Steel,
    Basalt,
    Patina,
    Custom,
}

impl AccentScheme {
    pub const PRESETS: [AccentScheme; 6] = [
        AccentScheme::Forge,
        AccentScheme::Vein,
        AccentScheme::Hematite,
        AccentScheme::Steel,
        AccentScheme::Basalt,
        AccentScheme::Patina,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AccentScheme::Forge => "forge",
            AccentScheme::Vein => "vein",
            AccentScheme::Hematite => "hematite",
            AccentScheme::Steel => "steel",
            AccentScheme::Basalt => "basalt",
            AccentScheme::Patina => "patina",
            AccentScheme::Custom => "custom",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "vein" => AccentScheme::Vein,
            "hematite" => AccentScheme::Hematite,
            "steel" => AccentScheme::Steel,
            "basalt" => AccentScheme::Basalt,
            "patina" => AccentScheme::Patina,
            "custom" => AccentScheme::Custom,
            _ => AccentScheme::Forge,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AccentScheme::Forge => "熔金 Forge",
            AccentScheme::Vein => "青矿 Vein",
            AccentScheme::Hematite => "赤铁 Hematite",
            AccentScheme::Steel => "寒钢 Steel",
            AccentScheme::Basalt => "玄岩 Basalt",
            AccentScheme::Patina => "铜绿 Patina",
            AccentScheme::Custom => "自定义",
        }
    }

    /// 明暗双态的主强调色 (light_hex, dark_hex)。
    pub fn swatch(self, dark: bool) -> u32 {
        match (self, dark) {
            (AccentScheme::Forge, false) => 0x825F28,
            (AccentScheme::Forge, true) => 0xD6B882,
            (AccentScheme::Vein, false) => 0x0C7780,
            (AccentScheme::Vein, true) => 0x35CFC4,
            (AccentScheme::Hematite, false) => 0xA53F28,
            (AccentScheme::Hematite, true) => 0xDD6A44,
            (AccentScheme::Steel, false) => 0x2A5D92,
            (AccentScheme::Steel, true) => 0x4D94D6,
            (AccentScheme::Basalt, false) => 0x9B6616,
            (AccentScheme::Basalt, true) => 0xE5A72C,
            (AccentScheme::Patina, false) => 0x2C7A5E,
            (AccentScheme::Patina, true) => 0x4CBB8F,
            (AccentScheme::Custom, false) => 0x825F28,
            (AccentScheme::Custom, true) => 0xD6B882,
        }
    }
}

/// 圆角档位（对应前端 --r-xs / --r-sm / --r-md 比例）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RadiusTier {
    Sharp,
    #[default]
    Default,
    Soft,
}

impl RadiusTier {
    pub fn as_str(self) -> &'static str {
        match self {
            RadiusTier::Sharp => "sharp",
            RadiusTier::Default => "default",
            RadiusTier::Soft => "soft",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "sharp" => RadiusTier::Sharp,
            "soft" => RadiusTier::Soft,
            _ => RadiusTier::Default,
        }
    }

    pub fn control_px(self) -> f32 {
        match self {
            RadiusTier::Sharp => 4.,
            RadiusTier::Default => 6.,
            RadiusTier::Soft => 9.,
        }
    }

    pub fn card_px(self) -> f32 {
        match self {
            RadiusTier::Sharp => 6.,
            RadiusTier::Default => 10.,
            RadiusTier::Soft => 14.,
        }
    }
}

/// 全局字号缩放（配合 rem 与基础排版）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum FontScale {
    Compact,
    #[default]
    Default,
    Comfortable,
}

impl FontScale {
    pub fn as_str(self) -> &'static str {
        match self {
            FontScale::Compact => "compact",
            FontScale::Default => "default",
            FontScale::Comfortable => "comfortable",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "compact" => FontScale::Compact,
            "comfortable" => FontScale::Comfortable,
            _ => FontScale::Default,
        }
    }

    pub fn body_px(self) -> f32 {
        match self {
            FontScale::Compact => 12.5,
            FontScale::Default => 13.5,
            FontScale::Comfortable => 14.5,
        }
    }
}

/// 用户可自定义的主题偏好（持久化到 `gpui-ui.json`）。
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ThemePrefs {
    pub scheme: AccentScheme,
    pub custom_accent: String,
    pub radius: RadiusTier,
    pub scale: FontScale,
}

/// 解析 `#RRGGBB` 或 `RRGGBB` 十六进制颜色。
pub fn parse_hex_color(raw: &str) -> Option<u32> {
    let s = raw.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

/// 计算相对亮度，用于自动挑选强调色上的高对比前景墨色。
fn relative_luminance(rgb: u32) -> f32 {
    let ch = |shift: u32| {
        let v = ((rgb >> shift) & 0xFF) as f32 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}

fn shift_rgb(rgb: u32, factor: f32) -> u32 {
    let clamp = |v: f32| v.round().clamp(0.0, 255.0) as u32;
    let r = clamp(((rgb >> 16) & 0xFF) as f32 * factor);
    let g = clamp(((rgb >> 8) & 0xFF) as f32 * factor);
    let b = clamp((rgb & 0xFF) as f32 * factor);
    (r << 16) | (g << 8) | b
}

/// 状态色调。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Brand,
    Jade,
    Ruby,
    Amber,
    Sky,
    None,
}

fn hex(v: u32) -> Hsla {
    gpui_kit::rgb(v).into()
}

fn alpha(v: u32, a: f32) -> Hsla {
    let c: Hsla = gpui_kit::rgb(v).into();
    c.opacity(a)
}

/// 颜色令牌（Monolith Obsidian/Frost 中性表面 + 注入的强调色与圆角）。
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Palette {
    pub skin: Skin,
    pub dark: bool,

    pub bg: Hsla,
    pub bg2: Hsla,
    pub title_bg: Hsla,
    pub side_bg: Hsla,
    pub status_bg: Hsla,
    pub panel: Hsla,
    pub panel2: Hsla,
    pub input: Hsla,
    pub line: Hsla,
    pub line2: Hsla,
    pub line_soft: Hsla,
    pub ink: Hsla,
    pub ink2: Hsla,
    pub ink3: Hsla,

    pub accent: Hsla,
    pub accent2: Hsla,
    pub accent_ink: Hsla,
    pub accent_soft: Hsla,
    pub accent_text: Hsla,

    pub good: Hsla,
    pub warn: Hsla,
    pub bad: Hsla,
    pub sky: Hsla,
    pub good_text: Hsla,
    pub bad_text: Hsla,
    pub sky_text: Hsla,

    pub hover: Hsla,
    pub active: Hsla,
    pub danger: Hsla,
    pub danger_ink: Hsla,
    pub thumb: Hsla,
    pub toast_bg: Hsla,
    pub toast_line: Hsla,
    pub scrim: Hsla,
    pub shadow: Hsla,

    // 保留旧字段作为语义回退（不再用于贴纸风）
    pub purple: Hsla,
    pub coral: Hsla,
    pub sun: Hsla,
    pub mint: Hsla,
    pub p_sky: Hsla,
    pub tint_purple: Hsla,
    pub tint_coral: Hsla,
    pub tint_sun: Hsla,
    pub tint_mint: Hsla,
    pub tint_sky: Hsla,
    pub ink_purple: Hsla,
    pub ink_coral: Hsla,
    pub ink_sun: Hsla,
    pub ink_sky: Hsla,
    pub ink_mint: Hsla,
    pub switch_off: Hsla,
    pub knob: Hsla,
    pub danger2: Hsla,
    pub seg_track: Hsla,
    pub seg_on: Hsla,
    pub moon_icon: Hsla,
    pub sun_ico: Hsla,

    radius_card: f32,
    radius_ctrl: f32,
}

impl Palette {
    /// Prism 已移除，始终返回 false。
    #[inline]
    pub fn is_prism(self) -> bool {
        false
    }

    /// 卡片圆角（跟随自定义圆角档位）。
    pub fn radius(self) -> Pixels {
        px(self.radius_card)
    }

    /// 控件圆角（跟随自定义圆角档位）。
    #[allow(dead_code)]
    pub fn radius_sm(self) -> Pixels {
        px(self.radius_ctrl)
    }

    /// 贴纸徽章等高饱和色块上的深色前景墨色。
    pub fn sticker_ink(self) -> Hsla {
        hex(0x1A1424)
    }

    /// 危险色实底（如窗口关闭按钮悬停）上的前景色。
    pub fn on_bad(self) -> Hsla {
        hex(0xFFFFFF)
    }

    /// 状态色调（徽章/状态点）：返回 (文字, 边框, 淡底)。
    pub fn tone_colors(self, tone: Tone) -> (Hsla, Hsla, Hsla) {
        match tone {
            Tone::Brand => (
                self.accent_text,
                self.accent.opacity(0.42),
                self.accent_soft,
            ),
            Tone::Jade => (
                self.good_text,
                self.good.opacity(0.35),
                self.good.opacity(0.11),
            ),
            Tone::Ruby => (
                self.bad_text,
                self.bad.opacity(0.35),
                self.bad.opacity(0.10),
            ),
            Tone::Amber => (
                self.warn,
                self.warn.opacity(0.35),
                self.warn.opacity(0.11),
            ),
            Tone::Sky => (
                self.sky_text,
                self.sky.opacity(0.35),
                self.sky.opacity(0.11),
            ),
            Tone::None => (self.ink2, self.line2, self.panel.opacity(0.)),
        }
    }
}

/// 暗色基准：对齐 `web/src/styles/monolith/monolith-tokens.css` Obsidian。
static OBSIDIAN_DARK: LazyLock<Palette> = LazyLock::new(|| Palette {
    skin: Skin::Refined,
    dark: true,
    bg: hex(0x09090B),
    bg2: hex(0x0C0C0F),
    title_bg: hex(0x0C0C0F),
    side_bg: hex(0x0C0C0F),
    status_bg: hex(0x0C0C0F),
    panel: hex(0x111114),
    panel2: hex(0x17171C),
    input: hex(0x0C0C0F),
    line: alpha(0xFFFFFF, 0.08),
    line2: alpha(0xFFFFFF, 0.16),
    line_soft: alpha(0xFFFFFF, 0.08),
    ink: hex(0xFAFAFA),
    ink2: hex(0xA1A1AA),
    ink3: hex(0x71717A),
    accent: hex(0xD6B882),
    accent2: hex(0xE6CB9A),
    accent_ink: hex(0x14120E),
    accent_soft: alpha(0xD6B882, 0.13),
    accent_text: hex(0xE6CB9A),
    good: hex(0x34D399),
    warn: hex(0xF59E0B),
    bad: hex(0xF87171),
    sky: hex(0x38BDF8),
    good_text: hex(0x34D399),
    bad_text: hex(0xF87171),
    sky_text: hex(0x38BDF8),
    hover: hex(0x1B1B21),
    active: hex(0x23232A),
    danger: hex(0xDC2626),
    danger_ink: hex(0xFAFAFA),
    thumb: hex(0x27272A),
    toast_bg: hex(0x17171C),
    toast_line: alpha(0xFFFFFF, 0.14),
    scrim: alpha(0x000000, 0.64),
    shadow: alpha(0x000000, 0.48),
    purple: hex(0xA78BFA),
    coral: hex(0xF87171),
    sun: hex(0xF59E0B),
    mint: hex(0x34D399),
    p_sky: hex(0x38BDF8),
    tint_purple: alpha(0xA78BFA, 0.13),
    tint_coral: alpha(0xF87171, 0.12),
    tint_sun: alpha(0xF59E0B, 0.13),
    tint_mint: alpha(0x34D399, 0.12),
    tint_sky: alpha(0x38BDF8, 0.12),
    ink_purple: hex(0xA78BFA),
    ink_coral: hex(0xF87171),
    ink_sun: hex(0xF59E0B),
    ink_sky: hex(0x38BDF8),
    ink_mint: hex(0x34D399),
    switch_off: hex(0x27272A),
    knob: hex(0xFAFAFA),
    danger2: hex(0xB91C1C),
    seg_track: hex(0x0C0C0F),
    seg_on: hex(0xD6B882),
    moon_icon: hex(0xA1A1AA),
    sun_ico: hex(0xF59E0B),
    radius_card: 10.,
    radius_ctrl: 6.,
});

/// 亮色基准：对齐 `web/src/styles/monolith/monolith-tokens.css` Frost。
static FROST_LIGHT: LazyLock<Palette> = LazyLock::new(|| Palette {
    skin: Skin::Refined,
    dark: false,
    bg: hex(0xFAFAFA),
    bg2: hex(0xF4F4F5),
    title_bg: hex(0xF4F4F5),
    side_bg: hex(0xF4F4F5),
    status_bg: hex(0xF4F4F5),
    panel: hex(0xFFFFFF),
    panel2: hex(0xF4F4F5),
    input: hex(0xFFFFFF),
    line: alpha(0x09090B, 0.08),
    line2: alpha(0x09090B, 0.16),
    line_soft: alpha(0x09090B, 0.08),
    ink: hex(0x09090B),
    ink2: hex(0x52525B),
    ink3: hex(0x71717A),
    accent: hex(0x825F28),
    accent2: hex(0x6D4F20),
    accent_ink: hex(0xFAF8F3),
    accent_soft: alpha(0x825F28, 0.10),
    accent_text: hex(0x6D4F20),
    good: hex(0x059669),
    warn: hex(0xD97706),
    bad: hex(0xDC2626),
    sky: hex(0x0284C7),
    good_text: hex(0x059669),
    bad_text: hex(0xDC2626),
    sky_text: hex(0x0284C7),
    hover: hex(0xF0F0F2),
    active: hex(0xE4E4E7),
    danger: hex(0xDC2626),
    danger_ink: hex(0xFFFFFF),
    thumb: hex(0xD4D4D8),
    toast_bg: hex(0xFFFFFF),
    toast_line: alpha(0x09090B, 0.14),
    scrim: alpha(0x000000, 0.46),
    shadow: alpha(0x000000, 0.20),
    purple: hex(0x7C3AED),
    coral: hex(0xDC2626),
    sun: hex(0xD97706),
    mint: hex(0x059669),
    p_sky: hex(0x0284C7),
    tint_purple: alpha(0x7C3AED, 0.10),
    tint_coral: alpha(0xDC2626, 0.10),
    tint_sun: alpha(0xD97706, 0.11),
    tint_mint: alpha(0x059669, 0.10),
    tint_sky: alpha(0x0284C7, 0.10),
    ink_purple: hex(0x7C3AED),
    ink_coral: hex(0xDC2626),
    ink_sun: hex(0xD97706),
    ink_sky: hex(0x0284C7),
    ink_mint: hex(0x059669),
    switch_off: hex(0xD4D4D8),
    knob: hex(0xFFFFFF),
    danger2: hex(0xB91C1C),
    seg_track: hex(0xF4F4F5),
    seg_on: hex(0x825F28),
    moon_icon: hex(0x52525B),
    sun_ico: hex(0xD97706),
    radius_card: 10.,
    radius_ctrl: 6.,
});

/// 按当前自定义偏好生成完整色板。
pub fn palette_for(prefs: &ThemePrefs, dark: bool) -> Palette {
    let mut p = if dark { *OBSIDIAN_DARK } else { *FROST_LIGHT };
    p.radius_card = prefs.radius.card_px();
    p.radius_ctrl = prefs.radius.control_px();

    // 注入强调色（Forge 保留 Monolith 精确默认值，其余预设或 Custom 动态计算）。
    if prefs.scheme != AccentScheme::Forge {
        let accent_hex = if prefs.scheme == AccentScheme::Custom {
            parse_hex_color(&prefs.custom_accent).unwrap_or_else(|| AccentScheme::Forge.swatch(dark))
        } else {
            prefs.scheme.swatch(dark)
        };
        let hover_hex = if dark {
            shift_rgb(accent_hex, 1.12)
        } else {
            shift_rgb(accent_hex, 0.86)
        };
        let on_accent = if relative_luminance(accent_hex) > 0.42 {
            hex(0x09090B)
        } else {
            hex(0xFAFAFA)
        };
        p.accent = hex(accent_hex);
        p.accent2 = hex(hover_hex);
        p.accent_ink = on_accent;
        p.accent_soft = alpha(accent_hex, if dark { 0.14 } else { 0.10 });
        p.accent_text = if dark { hex(hover_hex) } else { hex(accent_hex) };
        p.seg_on = p.accent;
        p.purple = p.accent;
        p.tint_purple = p.accent_soft;
        p.ink_purple = p.accent_text;
    }

    p
}

/// 兼容旧签名：读取全局 `ThemePrefs` 生成当前色板。
pub fn palette(_skin: Skin, dark: bool) -> Palette {
    let prefs = current_prefs();
    palette_for(&prefs, dark)
}

/// 把色板与自定义偏好写进当前 GPUI `Theme`。
pub fn apply_prefs(cx: &mut gpui_kit::App, prefs: &ThemePrefs, dark: bool) {
    Theme::change(
        if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    set_prefs(prefs.clone());
    let p = palette_for(prefs, dark);
    let theme: &mut Theme = Theme::global_mut(cx);

    // 底色与分层
    theme.background = p.bg;
    theme.foreground = p.ink;
    theme.muted = p.panel2;
    theme.muted_foreground = p.ink3;
    theme.popover = p.panel;
    theme.popover_foreground = p.ink;
    theme.secondary = p.panel;
    theme.secondary_foreground = p.ink;
    theme.secondary_hover = p.panel2;
    theme.border = p.line;
    theme.input = p.input;
    theme.ring = p.accent.opacity(0.55);
    theme.overlay = p.scrim;
    theme.window_border = p.line2;

    // 强调色
    theme.primary = p.accent;
    theme.primary_foreground = p.accent_ink;
    theme.primary_hover = p.accent2;
    theme.primary_active = p.accent2;
    theme.selection = p.accent.opacity(0.28);

    // 语义色
    theme.danger = p.bad;
    theme.danger_foreground = p.danger_ink;
    theme.success = p.good;
    theme.success_foreground = if dark { hex(0x09090B) } else { hex(0xFFFFFF) };
    theme.warning = p.warn;
    theme.warning_foreground = if dark { hex(0x09090B) } else { hex(0xFFFFFF) };
    theme.info = p.sky;
    theme.info_foreground = if dark { hex(0x09090B) } else { hex(0xFFFFFF) };
    theme.link = p.accent_text;
    theme.link_hover = p.accent;

    // 按钮
    theme.button = p.panel2;
    theme.button_hover = p.active;
    theme.button_active = p.active;
    theme.button_foreground = p.ink;
    theme.button_primary = p.accent;
    theme.button_primary_hover = p.accent2;
    theme.button_primary_foreground = p.accent_ink;

    // 侧栏 / 状态栏 / 标题栏
    theme.sidebar = p.side_bg;
    theme.sidebar_foreground = p.ink2;
    theme.sidebar_border = p.line;
    theme.sidebar_accent = p.hover;
    theme.sidebar_accent_foreground = p.ink;
    theme.sidebar_primary = p.accent;
    theme.sidebar_primary_foreground = p.accent_ink;
    theme.status_bar = p.status_bg;
    theme.status_bar_border = p.line;
    theme.title_bar = p.title_bg;
    theme.title_bar_border = p.line;

    // 列表 / 表格 / 滚动条
    theme.colors.list = p.panel;
    theme.colors.list_hover = p.hover;
    theme.colors.list_active = p.active;
    theme.colors.list_active_border = p.accent;
    theme.colors.list_head = p.panel2;
    theme.scrollbar = p.line;
    theme.scrollbar_thumb = p.line2;
    theme.scrollbar_thumb_hover = p.ink3;
    theme.progress_bar = p.accent;
    theme.skeleton = p.panel2;
    theme.switch = p.accent;
    theme.switch_thumb = p.knob;
    theme.slider_bar = p.line2;
    theme.slider_thumb = p.accent;
    theme.tab = p.panel2;
    theme.tab_active = p.panel;
    theme.tab_active_foreground = p.ink;
    theme.tab_foreground = p.ink3;
    theme.tab_bar = p.bg2;
    theme.table = p.panel;
    theme.table_head = p.panel2;
    theme.table_hover = p.hover;
    theme.table_row_border = p.line;
    theme.drag_border = p.accent;
    theme.drop_target = p.accent_soft;

    let colors = theme.colors;
    theme.tokens = colors.into();

    theme.font_size = px(prefs.scale.body_px());
    theme.mono_font_size = px((prefs.scale.body_px() - 1.0).max(11.5));
    theme.font_family = crate::widgets::UI_FONT.into();
    theme.mono_font_family = crate::widgets::MONO_FONT.into();
    theme.radius = px(prefs.radius.control_px());
    theme.radius_lg = px(prefs.radius.card_px());
    theme.window_radius = px(0.);
    theme.shadow = true;

    cx.refresh_windows();
}

// ---------------------------------------------------------------- 全局状态

static ACTIVE_PREFS: LazyLock<RwLock<ThemePrefs>> =
    LazyLock::new(|| RwLock::new(ThemePrefs::default()));

static MOTION: AtomicBool = AtomicBool::new(true);

pub fn motion_enabled() -> bool {
    MOTION.load(Ordering::Relaxed)
}

pub fn set_motion(on: bool) {
    MOTION.store(on, Ordering::Relaxed);
}

pub fn current_prefs() -> ThemePrefs {
    ACTIVE_PREFS
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

fn set_prefs(prefs: ThemePrefs) {
    if let Ok(mut g) = ACTIVE_PREFS.write() {
        *g = prefs;
    }
}

pub fn active_skin() -> Skin {
    Skin::Refined
}

// ---------------------------------------------------------------- 持久化

#[cfg(not(target_family = "wasm"))]
#[path = "skin_store.rs"]
mod skin_store;
#[cfg(not(target_family = "wasm"))]
pub use skin_store::{load_prefs, save_prefs, save_skin};
