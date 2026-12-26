use super::{AccentScheme, FontScale, RadiusTier, ThemePrefs};
use std::path::PathBuf;

fn ui_state_path() -> Option<PathBuf> {
    trovepal_core::appdata::ensure()
        .ok()
        .map(|d| d.join("gpui-ui.json"))
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct UiState {
    /// 已移除 Prism，保留字段以兼容旧配置反序列化。
    #[serde(default, skip_serializing)]
    #[allow(dead_code)]
    skin: String,
    #[serde(default)]
    scheme: String,
    #[serde(default)]
    custom_accent: String,
    #[serde(default)]
    radius: String,
    #[serde(default)]
    scale: String,
}

pub fn load_prefs() -> ThemePrefs {
    let Some(path) = ui_state_path() else {
        return ThemePrefs::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return ThemePrefs::default();
    };
    let st: UiState = serde_json::from_str(&text).unwrap_or_default();
    ThemePrefs {
        scheme: AccentScheme::parse(&st.scheme),
        custom_accent: st.custom_accent,
        radius: RadiusTier::parse(&st.radius),
        scale: FontScale::parse(&st.scale),
    }
}

pub fn save_prefs(prefs: &ThemePrefs) {
    let Some(path) = ui_state_path() else { return };
    let st = UiState {
        skin: String::new(),
        scheme: prefs.scheme.as_str().to_string(),
        custom_accent: prefs.custom_accent.clone(),
        radius: prefs.radius.as_str().to_string(),
        scale: prefs.scale.as_str().to_string(),
    };
    match serde_json::to_string_pretty(&st) {
        Ok(text) => {
            if let Err(e) = std::fs::write(&path, text) {
                trovepal_core::diag::warn("ui-state", format!("write {path:?} failed: {e}"));
            }
        }
        Err(e) => trovepal_core::diag::warn("ui-state", format!("serialize failed: {e}")),
    }
}

/// 兼容旧接口。
#[allow(dead_code)]
pub fn save_skin(_skin: super::Skin) {}
