//! Offline audit data is keyed by exact bytes, independent of worker scene selection.
use super::*;
pub(super) fn lookup(bytes: &[u8]) -> Option<&'static J> {
    static REPORT: std::sync::OnceLock<J> = std::sync::OnceLock::new();
    let data = REPORT.get_or_init(|| {
        serde_json::from_str(include_str!("compatibility.json")).expect("embedded SWF audit")
    });
    data.get(iggy_preview::embedded::hash(bytes))
}
pub(super) fn auto_init_table() -> &'static J {
    static TABLE: std::sync::OnceLock<J> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        serde_json::from_str(include_str!("auto_init.json")).expect("embedded auto-init policy")
    })
}
#[derive(Debug, Clone, PartialEq)]
pub(super) enum AutoInitPlan {
    Simulated { steps: Vec<J> },
    Replay { steps: Vec<J> },
    DisabledByUser,
    NativeMatched,
    NativeUnmatched,
}
impl AutoInitPlan {
    pub(super) fn uses_simulation(&self) -> bool {
        matches!(self, Self::Simulated { .. })
    }
    pub(super) fn steps(&self) -> &[J] {
        match self {
            Self::Simulated { steps } | Self::Replay { steps } => steps,
            _ => &[],
        }
    }
    pub(super) fn has_preset(&self) -> bool {
        matches!(
            self,
            Self::Simulated { .. } | Self::Replay { .. } | Self::DisabledByUser
        )
    }
    pub(super) fn mode_label_key(&self) -> &'static str {
        match self {
            Self::Simulated { .. } => "modeSimulated",
            Self::Replay { .. } => "modePreset",
            Self::DisabledByUser => "modeNativeDisabled",
            Self::NativeMatched => "modeNative",
            Self::NativeUnmatched => "modeNativeNoPreset",
        }
    }
}
pub(super) fn resolve_auto_init(
    audit: Option<&J>,
    simulate_enabled: bool,
    table: &J,
) -> AutoInitPlan {
    // Only exact byte-hash matches may select an auto-init policy. Never match by filename.
    let Some(audit) = audit else {
        return AutoInitPlan::NativeUnmatched;
    };
    let Some(name) = audit["name"].as_str() else {
        return AutoInitPlan::NativeMatched;
    };
    let Some(entry) = table["scenes"].get(name) else {
        return AutoInitPlan::NativeMatched;
    };
    if !simulate_enabled {
        return AutoInitPlan::DisabledByUser;
    }
    let steps = match entry.get("steps") {
        None => Vec::new(),
        Some(v) => {
            let Some(arr) = v.as_array() else {
                return AutoInitPlan::NativeMatched;
            };
            if arr.len() > 256 || !arr.iter().all(valid_step) {
                return AutoInitPlan::NativeMatched;
            }
            arr.clone()
        }
    };
    let want_sim = entry["simulate"] == true && audit["simulated"] == true;
    if want_sim {
        AutoInitPlan::Simulated { steps }
    } else if !steps.is_empty() {
        AutoInitPlan::Replay { steps }
    } else {
        AutoInitPlan::NativeMatched
    }
}
impl Movie {
    pub(super) fn display_scene(&self) -> &str {
        self.audit
            .and_then(|a| a["name"].as_str())
            .unwrap_or(self.scene)
    }
    pub(super) fn initial_pack(&self) -> presets::Pack {
        if let Some(p) = self
            .audit
            .and_then(|a| a.get("pack"))
            .and_then(|v| presets::Pack::parse(&v.to_string()).ok())
        {
            return p;
        }
        presets::builtin(self.scene)
    }
}
impl Inspector {
    pub(super) fn simulated_scene(&self) -> bool {
        self.movie.audit.is_some_and(|a| a["simulated"] == true)
    }
    pub(super) fn replay_help(&self) -> String {
        let Some(key) = self
            .movie
            .audit
            .and_then(|a| a["example"].as_str())
            .filter(|k| !k.is_empty())
        else {
            return label("planHelp");
        };
        label(key)
    }

    pub(super) fn compatibility(&self, p: &Palette) -> AnyElement {
        let mut body = v_flex()
            .id("swf-audit")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2()
            .p_1();
        let Some(a) = self.movie.audit else {
            return body.child(label("auditUnknown")).into_any_element();
        };
        let text = |k: &str| a[k].as_str().unwrap_or_default().to_owned();
        body = body
            .child(div().text_color(p.accent_text).child(format!(
                "{}.swf · {}",
                text("name"),
                label(if self.simulated_scene() {
                    "auditSimVersion"
                } else {
                    "auditVersion"
                })
            )))
            .child(format!(
                "{} {}  ·  {} {}  ·  {} {}",
                label("auditScan"),
                a["count"],
                label("auditTyped"),
                a["typed"],
                label("auditBound"),
                if a["observation"] == true {
                    a["bound"].to_string()
                } else {
                    "—".to_owned()
                }
            ))
            .child(format!(
                "{}  ·  {}  ·  {}",
                text("size"),
                label(&text("render")),
                label(if a["clean"] == true {
                    "auditClean"
                } else {
                    "auditIssue"
                })
            ))
            .child(div().text_color(p.ink2).child(label("auditCalls")));
        for s in a["calls"].as_array().into_iter().flatten() {
            body = body.child(
                div()
                    .flex_none()
                    .text_color(if s["ok"] == true { p.ink } else { p.bad })
                    .child(s["text"].as_str().unwrap_or("").to_string()),
            )
        }
        if a["calls"].as_array().is_none_or(Vec::is_empty) {
            body = body.child(label("auditNoCall"))
        }
        for (key, title) in [
            ("icons", "auditIcons"),
            ("offline", "auditOffline"),
            ("missing", "auditMissing"),
            ("warnings", "auditWarnings"),
            ("observed", "auditNames"),
        ] {
            let list = text(key);
            if !list.is_empty() {
                body = body.child(
                    div()
                        .flex_none()
                        .text_color(if key == "observed" || key == "offline" {
                            p.ink2
                        } else {
                            p.warn
                        })
                        .child(format!("{} · {list}", label(title))),
                )
            }
        }
        body.child(
            div()
                .flex_none()
                .text_color(p.ink3)
                .child(label("auditScope")),
        )
        .into_any_element()
    }
}
#[cfg(test)]
mod tests {
    use super::{resolve_auto_init, AutoInitPlan, ReplayOrigin};
    use serde_json::json;

    #[test]
    fn recorded_diagnostics_are_bounded() {
        let mut r = super::Replay {
            origin: ReplayOrigin::Manual,
            baseline: vec![json!(["SWF → Rust", "GetData", "missing"])],
            diagnostics: 0,
            steps: Default::default(),
            index: 0,
            total: 0,
            wait: 0,
            expected: None,
        };
        let mut v = json!({"dir":"SWF → Rust","name":"GetData","source":"规则","error":"missing"});
        assert!(!r.accept_diagnostic(&v));
        v["source"] = "缺失".into();
        assert!(r.accept_diagnostic(&v));
        assert!(!r.accept_diagnostic(&v));
        assert_eq!(r.diagnostics, 1);
    }
    #[test]
    fn auto_init_table_matches_audit_and_valid_steps() {
        let data: super::J = serde_json::from_str(include_str!("compatibility.json")).unwrap();
        let table = super::auto_init_table();
        assert_eq!(table["version"], 1);
        let scenes = table["scenes"].as_object().unwrap();
        assert!(!scenes.contains_key("chat"));
        let by_name: std::collections::HashMap<&str, &super::J> = data
            .as_object()
            .unwrap()
            .values()
            .map(|row| (row["name"].as_str().unwrap(), row))
            .collect();
        for (name, entry) in scenes {
            let audit = by_name.get(name.as_str()).expect("scene in compatibility.json");
            if entry["simulate"] == true {
                assert_eq!(audit["simulated"], true, "{name} must be audited as simulated");
            }
            if let Some(steps) = entry.get("steps") {
                let arr = steps.as_array().expect("steps array");
                assert!(arr.len() <= 256);
                assert!(arr.iter().all(super::valid_step), "{name} invalid step");
            }
        }
    }
    #[test]
    fn resolve_auto_init_policy_cases() {
        let data: super::J = serde_json::from_str(include_str!("compatibility.json")).unwrap();
        let table = super::auto_init_table();
        let find = |name: &str| {
            data.as_object()
                .unwrap()
                .values()
                .find(|r| r["name"] == name)
                .unwrap()
        };
        let inv = resolve_auto_init(Some(find("inventory")), true, table);
        assert!(inv.uses_simulation() && inv.has_preset());
        assert!(!inv.steps().iter().any(|s| s["invoke"] == "setSlot"));

        let sheet = resolve_auto_init(Some(find("charsheet")), true, table);
        assert!(sheet.uses_simulation() && !sheet.steps().is_empty());

        let mkt = resolve_auto_init(Some(find("marketplace")), true, table);
        assert!(mkt.uses_simulation());
        assert!(!mkt.steps().iter().any(|s| s["invoke"] == "addListing"));

        let dps = resolve_auto_init(Some(find("dpsui")), true, table);
        assert!(!dps.uses_simulation() && !dps.steps().is_empty() && dps.has_preset());
        assert!(matches!(dps, AutoInitPlan::Replay { .. }));

        let gems = resolve_auto_init(Some(find("gems")), true, table);
        assert!(!gems.uses_simulation() && !gems.steps().is_empty() && gems.has_preset());
        assert!(matches!(gems, AutoInitPlan::Replay { .. }));

        let dialog = resolve_auto_init(Some(find("messagedialog")), true, table);
        assert!(!dialog.uses_simulation() && !dialog.steps().is_empty() && dialog.has_preset());
        assert!(matches!(dialog, AutoInitPlan::Replay { .. }));

        assert_eq!(
            table["scenes"].as_object().unwrap().len(),
            51
        );

        assert_eq!(
            resolve_auto_init(Some(find("chat")), true, table),
            AutoInitPlan::NativeMatched
        );
        assert_eq!(
            resolve_auto_init(None, true, table),
            AutoInitPlan::NativeUnmatched
        );
        assert_eq!(
            resolve_auto_init(Some(find("inventory")), false, table),
            AutoInitPlan::DisabledByUser
        );
        assert_eq!(
            resolve_auto_init(Some(find("chat")), false, table),
            AutoInitPlan::NativeMatched
        );
        let bad_table = json!({"version":1,"scenes":{"inventory":{"simulate":true,"steps":[{"bad":1}]}}});
        assert_eq!(
            resolve_auto_init(Some(find("inventory")), true, &bad_table),
            AutoInitPlan::NativeMatched
        );
        let escalated = json!({"version":1,"scenes":{"dpsui":{"simulate":true,"steps":[]}}});
        assert_eq!(
            resolve_auto_init(Some(find("dpsui")), true, &escalated),
            AutoInitPlan::NativeMatched
        );
    }
    #[test]
    fn audit_packs_are_valid() {
        let data: super::J = serde_json::from_str(include_str!("compatibility.json")).unwrap();
        assert_eq!(data.as_object().unwrap().len(), 108);
        for (key, row) in data.as_object().unwrap() {
            assert_eq!(key.len(), 64);
            assert!(key.bytes().all(|c| c.is_ascii_hexdigit()));
            if row["simulated"] == true {
                assert!(row["replay"].is_array());
                assert!(!row["example"].as_str().unwrap().is_empty());
            }
            if let Some(steps) = row["replay"].as_array() {
                assert!(steps.iter().all(super::valid_step));
                assert!(row["calls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|c| c["ok"] == true));
                assert_eq!(
                    steps
                        .iter()
                        .filter_map(|s| s["advanceFrames"].as_u64())
                        .sum::<u64>(),
                    30
                );
            }
            if let Some(p) = row.get("pack") {
                super::presets::Pack::parse(&p.to_string()).unwrap();
            }
        }
    }
}
