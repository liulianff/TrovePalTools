//! 图标资源：移植 mygo `internal/view/icons.go` 的图标集（24 网格、圆角线帽、
//! currentColor），并包一层 [`gpui_kit::AssetSource`] 把它们挂进 GPUI 的资源表。
//!
//! mygo 里默认风格（refined）把所有线条图标统一成 1.5 线宽、贴纸风格（prism）
//! 保留原始线宽，这里用 `appicon/r/<name>.svg` 与 `appicon/p/<name>.svg` 两个
//! 前缀区分。填充图标（QQ/B站/爱发电）不受线宽影响，两个前缀内容相同。
//!
//! 其余路径全部委托给 `gpui_kit::assets::Assets`（gpui-kit 自带的 Lucide 图标，
//! 过渡期页面还在用）。

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use gpui_kit::Result;
use gpui_kit::SharedString;

struct IconDef {
    body: &'static str,
    /// 原始线宽（贴纸风格用；填充图标忽略）
    stroke: f32,
    fill: bool,
    /// viewBox，空为 0 0 24 24
    view: &'static str,
}

macro_rules! def {
    ($name:literal, $stroke:literal, $body:literal) => {
        (
            $name,
            IconDef {
                body: $body,
                stroke: $stroke,
                fill: false,
                view: "",
            },
        )
    };
}

static DEFS: &[(&str, IconDef)] = &[
    def!(
        "refresh",
        2.,
        r#"<path d="M21 12a9 9 0 1 1-2.64-6.36M21 3v6h-6"/>"#
    ),
    def!(
        "mods",
        2.,
        r#"<rect x="3" y="3" width="7.5" height="7.5" rx="2"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="2"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="2"/><path d="M17.25 14v6.5M14 17.25h6.5"/>"#
    ),
    def!(
        "gear",
        1.8,
        r#"<circle cx="12" cy="12" r="3.2"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1.08-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1.08 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v0a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>"#
    ),
    def!(
        "info",
        2.,
        r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 7.8h.01"/>"#
    ),
    def!(
        "moon",
        1.8,
        r#"<path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/>"#
    ),
    def!(
        "sun",
        1.8,
        r#"<circle cx="12" cy="12" r="4.2"/><path d="M12 1.5v2M12 20.5v2M4.22 4.22l1.42 1.42M18.36 18.36l1.42 1.42M1.5 12h2M20.5 12h2M4.22 19.78l1.42-1.42M18.36 5.64l1.42-1.42"/>"#
    ),
    def!(
        "power",
        1.8,
        r#"<path d="M18.36 6.64a9 9 0 1 1-12.73 0M12 2v10"/>"#
    ),
    def!("minimize", 1.6, r#"<path d="M5 12h14"/>"#),
    def!(
        "maximize",
        1.6,
        r#"<rect x="5" y="5" width="14" height="14" rx="2"/>"#
    ),
    def!(
        "restore",
        1.6,
        r#"<rect x="4" y="8" width="12" height="12" rx="2"/><path d="M8 4h11a1 1 0 0 1 1 1v11"/>"#
    ),
    def!("close", 2., r#"<path d="M18 6L6 18M6 6l12 12"/>"#),
    def!("check", 2.2, r#"<path d="M20 6L9 17l-5-5"/>"#),
    def!(
        "checkCircle",
        2.,
        r#"<circle cx="12" cy="12" r="9"/><path d="M8.5 12.2l2.4 2.4 4.6-5"/>"#
    ),
    def!(
        "alert",
        2.,
        r#"<circle cx="12" cy="12" r="9"/><path d="M12 7.5v5.2M12 16.4h.01"/>"#
    ),
    def!(
        "warn",
        2.,
        r#"<path d="M10.3 4.1L2.6 17.4A2 2 0 0 0 4.3 20.4h15.4a2 2 0 0 0 1.7-3L13.7 4.1a2 2 0 0 0-3.4 0z"/><path d="M12 9.2v4.4M12 16.9h.01"/>"#
    ),
    def!(
        "infoCircle",
        2.,
        r#"<circle cx="12" cy="12" r="9"/><path d="M12 11.2v5M12 7.9h.01"/>"#
    ),
    def!(
        "download",
        2.,
        r#"<path d="M12 3v12M7 11l5 5 5-5M5 21h14"/>"#
    ),
    def!("upload", 2., r#"<path d="M12 16V4M7 8l5-5 5 5M5 21h14"/>"#),
    def!("arrowRight", 2., r#"<path d="M5 12h14M13 6l6 6-6 6"/>"#),
    def!("chevRight", 2.2, r#"<path d="M9 5l7 7-7 7"/>"#),
    def!("chevLeft", 2.2, r#"<path d="M15 5l-7 7 7 7"/>"#),
    def!("chevDown", 2.2, r#"<path d="M5 9l7 7 7-7"/>"#),
    def!(
        "search",
        2.,
        r#"<circle cx="11" cy="11" r="7"/><path d="M20 20l-3.6-3.6"/>"#
    ),
    def!(
        "folder",
        2.,
        r#"<path d="M3 7.5A2 2 0 0 1 5 5.5h3.7a2 2 0 0 1 1.6.8l1 1.4H19a2 2 0 0 1 2 2v7.3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"#
    ),
    def!(
        "globe",
        2.,
        r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a15 15 0 0 1 0 18M12 3a15 15 0 0 0 0 18"/>"#
    ),
    def!(
        "type",
        2.,
        r#"<path d="M4 6.5V5h16v1.5M12 5v14M8.6 19h6.8"/>"#
    ),
    def!(
        "spark",
        2.,
        r#"<path d="M12 3l1.9 5.4L19.3 10l-5.4 1.9L12 17.3l-1.9-5.4L4.7 10l5.4-1.6z"/><path d="M18.5 15.5l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z"/>"#
    ),
    def!(
        "external",
        2.,
        r#"<path d="M14 4h6v6M20 4l-8.5 8.5"/><path d="M19 14v5a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h5"/>"#
    ),
    def!(
        "trash",
        2.,
        r#"<path d="M4 7h16M9.5 7V5.2A1.2 1.2 0 0 1 10.7 4h2.6a1.2 1.2 0 0 1 1.2 1.2V7M6.5 7l.8 12.1A2 2 0 0 0 9.3 21h5.4a2 2 0 0 0 2-1.9L17.5 7M10 11v6M14 11v6"/>"#
    ),
    def!(
        "clock",
        2.,
        r#"<circle cx="12" cy="12" r="9"/><path d="M12 7.2V12l3.2 2"/>"#
    ),
    def!(
        "box",
        2.,
        r#"<path d="M20.5 8.2L12 3.5 3.5 8.2v7.6L12 20.5l8.5-4.7z"/><path d="M3.7 8.4L12 13l8.3-4.6M12 13v7.4"/>"#
    ),
    def!(
        "image",
        2.,
        r#"<rect x="3" y="4" width="18" height="16" rx="2.5"/><circle cx="9" cy="10" r="1.6"/><path d="M21 16l-4.7-4.4a1.6 1.6 0 0 0-2.2 0L4 20"/>"#
    ),
    def!(
        "user",
        2.,
        r#"<circle cx="12" cy="8" r="4"/><path d="M4 21c0-4.4 3.6-7 8-7s8 2.6 8 7"/>"#
    ),
    def!(
        "target",
        2.,
        r#"<circle cx="12" cy="12" r="8.5"/><circle cx="12" cy="12" r="4.2"/><path d="M12 1.8v3M12 19.2v3M1.8 12h3M19.2 12h3"/>"#
    ),
    def!(
        "link",
        2.,
        r#"<path d="M10.5 13.5a4 4 0 0 0 5.7 0l2.6-2.6a4 4 0 0 0-5.7-5.7L11.8 6.5"/><path d="M13.5 10.5a4 4 0 0 0-5.7 0l-2.6 2.6a4 4 0 0 0 5.7 5.7l1.3-1.3"/>"#
    ),
    def!("spinner", 2.2, r#"<path d="M21 12a9 9 0 1 1-6.22-8.56"/>"#),
    // 贴纸风页标题下的手绘波浪线（mygo scribble：100×8、线宽 3.6、随页面换色）
    (
        "scribble",
        IconDef {
            body: r#"<path d="M1 5 Q 13.25 1 25.5 5 T 50 5 T 74.5 5 T 99 5"/>"#,
            stroke: 3.6,
            fill: false,
            view: "0 0 100 10",
        },
    ),
    (
        "qq",
        IconDef {
            body: r#"<path d="m824.8 613.2c-16-51.4-34.4-94.6-62.7-165.3 4.4-185.7-72.8-335.9-250.6-335.9-179.8 0-255.3 153.2-250.5 335.9-28.4 70.8-46.7 113.7-62.7 165.3-34 109.5-23 154.8-14.6 155.8 18 2.2 70.1-82.4 70.1-82.4 0 49 25.2 112.9 79.8 159-26.4 8.1-85.7 29.9-71.6 53.8 11.4 19.3 196.2 12.3 249.5 6.3 53.3 6 238.1 13 249.5-6.3 14.1-23.8-45.3-45.7-71.6-53.8 54.6-46.2 79.8-110.1 79.8-159 0 0 52.1 84.6 70.1 82.4 8.5-1.1 19.5-46.4-14.5-155.8z"/>"#,
            stroke: 0.,
            fill: true,
            view: "164.3 112 694.5 806.7",
        },
    ),
    (
        "bilibili",
        IconDef {
            body: r#"<path d="M17.813 4.653h.854c1.51.054 2.769.578 3.773 1.574 1.004.995 1.524 2.249 1.56 3.76v7.36c-.036 1.51-.556 2.769-1.56 3.773s-2.262 1.524-3.773 1.56H5.333c-1.51-.036-2.769-.556-3.773-1.56S.036 18.858 0 17.347v-7.36c.036-1.511.556-2.765 1.56-3.76 1.004-.996 2.262-1.52 3.773-1.574h.774l-1.174-1.12a1.234 1.234 0 0 1-.373-.906c0-.356.124-.658.373-.907l.027-.027c.267-.249.573-.373.92-.373.347 0 .653.124.92.373L9.653 4.44c.071.071.134.142.187.213h4.267a.836.836 0 0 1 .16-.213l2.853-2.747c.267-.249.573-.373.92-.373.347 0 .662.151.929.4.267.249.391.551.391.907 0 .355-.124.657-.373.906zM5.333 7.24c-.746.018-1.373.276-1.88.773-.506.498-.769 1.13-.786 1.894v7.52c.017.764.28 1.395.786 1.893.507.498 1.134.756 1.88.773h13.334c.746-.017 1.373-.275 1.88-.773.506-.498.769-1.129.786-1.893v-7.52c-.017-.765-.28-1.396-.786-1.894-.507-.497-1.134-.755-1.88-.773zM8 11.107c.373 0 .684.124.933.373.25.249.383.569.4.96v1.173c-.017.391-.15.711-.4.96-.249.25-.56.374-.933.374s-.684-.125-.933-.374c-.25-.249-.383-.569-.4-.96V12.44c0-.373.129-.689.386-.947.258-.257.574-.386.947-.386zm8 0c.373 0 .684.124.933.373.25.249.383.569.4.96v1.173c-.017.391-.15.711-.4.96-.249.25-.56.374-.933.374s-.684-.125-.933-.374c-.25-.249-.383-.569-.4-.96V12.44c.017-.391.15-.711.4-.96.249-.249.56-.373.933-.373Z"/>"#,
            stroke: 0.,
            fill: true,
            view: "",
        },
    ),
    (
        "afdian",
        IconDef {
            body: r#"<path d="M9 14.234a.567.567 0 1 0 0 1.134.567.567 0 0 0 0-1.134m5.351 1.705a.567.567 0 1 0 0 1.135.567.567 0 0 0 0-1.135m8.401 1.436c-.189.095-.461.1-.713.013-.169-.06-.352-.116-.534-.172-.339-.104-.904-.276-1.011-.407a.533.533 0 1 0-.853.643c.059.08.139.146.22.209-.816 1.131-4.398 3.382-9.464 2.273-2.283-.5-3.819-1.413-4.444-2.639-.451-.885-.348-1.797-.133-2.293.62-1.29 5.097-4.261 7.955-5.943a.537.537 0 0 0 .188-.733c-.149-.254-.49-.356-.73-.189-.231.135-1.015.601-2.015 1.236-.338-.227-.923-.508-1.86-.6-1.486-.148-4.92-.805-6.029-1.275C2.535 7.162.731 6.27 1.131 5.267c.092-.234.527-.613 1.47-.974a8.5 8.5 0 0 1 1.995-.492l-.212.103c-.642.312-1.343.662-1.813 1.075-.034-.022-.07-.044-.094-.069a.527.527 0 0 0-.754-.017.533.533 0 0 0-.017.756c.19.2.471.35.829.465l.039.014c1.245.383 3.458.336 6.578.211 1.345-.052 2.615-.102 3.674-.082 3.512.07 6.152 1.469 8.07 4.279 1.178 1.725.753 3.426.079 4.903a1.4 1.4 0 0 1-.231-.222.54.54 0 0 0-.75-.085.535.535 0 0 0-.086.751c.109.137.665.778 1.355.724l.037-.002c.021-.003.042.001.064-.003.472-.086.768-.063 1.045.111.367.232.547.37.511.485-.021.073-.076.125-.168.177M8.19 11.418l-.315.231a1.6 1.6 0 0 1-.243-.32c.123-.038.33.007.558.089m14.733 4.356a1.9 1.9 0 0 0-.81-.27c.632-1.544 1.034-3.565-.336-5.572-2.096-3.072-5.101-4.668-8.93-4.744-1.091-.022-2.377.029-3.737.083-1.58.063-3.683.145-5.112.027.285-.155.588-.304.851-.431 1.006-.49 1.797-.872 1.535-1.548-.137-.396-.547-.603-1.219-.618C3.748 2.669.688 3.489.138 4.872c-.31.779-.361 2.282 2.775 3.61 1.29.548 4.934 1.216 6.341 1.355.397.039.701.119.931.205a75 75 0 0 0-.986.664c-.577-.329-1.521-.718-2.226-.237a.94.94 0 0 0-.435.768c-.01.385.224.763.486 1.066-1.038.83-1.877 1.634-2.175 2.253-.332.762-.467 2.008.153 3.224.786 1.544 2.524 2.62 5.166 3.199 3.454.755 6.437.075 8.411-.966 1.099-.579 1.878-1.27 2.257-1.887l.356.113c.169.051.338.103.496.159.522.181 1.1.157 1.545-.068l.025-.013c.336-.177.577-.46.683-.803.285-.922-.528-1.432-1.018-1.74"/>"#,
            stroke: 0.,
            fill: true,
            view: "",
        },
    ),
];

/// 组装一份 SVG 源码；`refined=true` 用 1.5 统一线宽。
fn svg_source(name: &str, refined: bool) -> Option<String> {
    let d = DEFS.iter().find(|(n, _)| *n == name).map(|(_, d)| d)?;
    let view = if d.view.is_empty() {
        "0 0 24 24"
    } else {
        d.view
    };
    let src = if d.fill {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view}" fill="currentColor">{}</svg>"#,
            d.body
        )
    } else {
        let w = if refined { 1.5 } else { d.stroke };
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view}" fill="none" stroke="currentColor" stroke-width="{w}" stroke-linecap="round" stroke-linejoin="round">{}</svg>"#,
            d.body
        )
    };
    Some(src)
}

/// 渲染图标用的资源路径（`appicon/{r|p}/{name}.svg`）。
pub fn icon_path(name: &str, refined: bool) -> SharedString {
    format!("appicon/{}/{name}.svg", if refined { "r" } else { "p" }).into()
}

static CACHE: LazyLock<Mutex<HashMap<(String, bool), Option<Arc<[u8]>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn icon_bytes(name: &str, refined: bool) -> Option<Arc<[u8]>> {
    let key = (name.to_string(), refined);
    if let Ok(mut cache) = CACHE.lock() {
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
        let built = svg_source(name, refined).map(|s| -> Arc<[u8]> { s.into_bytes().into() });
        cache.insert(key, built.clone());
        return built;
    }
    svg_source(name, refined).map(|s| -> Arc<[u8]> { s.into_bytes().into() })
}

/// 品牌图（web 前端 brand-128.png，标题栏/侧栏 logo 用，`img("brand.png")`）。
pub(crate) static BRAND_PNG: &[u8] = include_bytes!("assets/brand.png");

/// ActionScript `.as` 文件图标（从 Flash CS6 `Flash.exe,7` 提取）。
pub(crate) static AS_FILE_PNG: &[u8] = include_bytes!("assets/as-file.png");

/// 委托 gpui-kit 自带资源、并额外提供 `appicon/*` 图标的资源表。
pub struct AppAssets;

impl gpui_kit::AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "brand.png" {
            return Ok(Some(Cow::Borrowed(BRAND_PNG)));
        }
        if path == "as-file.png" {
            return Ok(Some(Cow::Borrowed(AS_FILE_PNG)));
        }
        if let Some(rest) = path.strip_prefix("appicon/") {
            let (variant, file) = rest.split_once('/').unwrap_or(("", ""));
            let name = file.strip_suffix(".svg").unwrap_or(file);
            return Ok(icon_bytes(name, variant == "r").map(|b| Cow::Owned(b.to_vec())));
        }
        #[cfg(not(target_family = "wasm"))]
        {
            gpui_kit::assets::Assets.load(path)
        }
        #[cfg(target_family = "wasm")]
        {
            gpui_kit::assets::Assets::default().load(path)
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        #[cfg(not(target_family = "wasm"))]
        {
            gpui_kit::assets::Assets.list(path)
        }
        #[cfg(target_family = "wasm")]
        {
            gpui_kit::assets::Assets::default().list(path)
        }
    }
}
