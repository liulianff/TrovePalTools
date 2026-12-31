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
    Simulated { steps: Vec<J>, external: bool },
    ExternalReplay { steps: Vec<J>, host_rules: Vec<J> },
    ModReplay { steps: Vec<J>, with_cfg: bool },
    ModCfgOnly { steps: Vec<J> },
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
            Self::Simulated { steps, .. }
            | Self::ExternalReplay { steps, .. }
            | Self::ModReplay { steps, .. }
            | Self::ModCfgOnly { steps }
            | Self::Replay { steps } => steps,
            _ => &[],
        }
    }
    pub(super) fn host_rules(&self) -> &[J] {
        match self {
            Self::ExternalReplay { host_rules, .. } => host_rules,
            _ => &[],
        }
    }
    pub(super) fn has_preset(&self) -> bool {
        matches!(
            self,
            Self::Simulated { .. }
                | Self::ExternalReplay { .. }
                | Self::ModReplay { .. }
                | Self::ModCfgOnly { .. }
                | Self::Replay { .. }
                | Self::DisabledByUser
        )
    }
    pub(super) fn mode_label_key(&self) -> &'static str {
        match self {
            Self::Simulated { external: true, .. } => "modeExternalPack",
            Self::Simulated { external: false, .. } => "modeSimulated",
            Self::ExternalReplay { .. } => "modeExternalPack",
            Self::ModReplay { with_cfg: true, .. } => "modeModReplayCfg",
            Self::ModReplay { with_cfg: false, .. } => "modeModReplay",
            Self::ModCfgOnly { .. } => "modeModCfg",
            Self::Replay { .. } => "modePreset",
            Self::DisabledByUser => "modeNativeDisabled",
            Self::NativeMatched => "modeNative",
            Self::NativeUnmatched => "modeNativeNoPreset",
        }
    }
}

pub(super) fn filter_steps_for_catalog(steps: &[J], catalog: &[J]) -> Vec<J> {
    if catalog.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut kept_invoke = false;
    for step in steps {
        if step.get("advanceFrames").is_some() {
            if out.last().is_none_or(|prev: &J| prev.get("advanceFrames").is_none()) {
                out.push(step.clone());
            }
            continue;
        }
        let Some(name) = step["invoke"].as_str() else {
            continue;
        };
        let Some(def) = catalog.iter().find(|f| f["name"].as_str() == Some(name)) else {
            continue;
        };
        let argc = step["args"].as_array().map_or(0, Vec::len);
        let ok = match def.get("params").and_then(J::as_array) {
            Some(params) if !params.is_empty() => presets::accepts(params, argc),
            _ => def["typed"] != true || def["rest"] == true || argc == 0,
        };
        if ok {
            out.push(step.clone());
            kept_invoke = true;
        }
    }
    if !kept_invoke {
        return Vec::new();
    }
    while out.last().is_some_and(|s| s.get("advanceFrames").is_some()) {
        out.pop();
    }
    out.truncate(256);
    out
}

pub(super) fn build_mod_cfg_steps(entries: &[(String, String)], catalog: &[J]) -> Vec<J> {
    if entries.is_empty() || catalog.is_empty() {
        return Vec::new();
    }
    let has_loader = catalog
        .iter()
        .any(|f| f["name"].as_str() == Some("loadModConfiguration"));
    if !has_loader {
        return Vec::new();
    }
    entries
        .iter()
        .take(128)
        .map(|(k, v)| json!({"invoke": "loadModConfiguration", "args": [k, v]}))
        .collect()
}

fn prepend_steps(prefix: &[J], body: &[J]) -> Vec<J> {
    if prefix.is_empty() {
        return body.to_vec();
    }
    let mut out = Vec::with_capacity((prefix.len() + body.len() + 1).min(256));
    if body.first().is_some_and(|s| s.get("advanceFrames").is_some()) {
        out.push(body[0].clone());
        out.extend(prefix.iter().cloned());
        out.extend(body[1..].iter().cloned());
    } else {
        out.push(json!({"advanceFrames": 2}));
        out.extend(prefix.iter().cloned());
        out.extend(body.iter().cloned());
    }
    out.truncate(256);
    out
}

pub(super) fn resolve_auto_init_full(
    audit: Option<&J>,
    swf_stem: &str,
    simulate_enabled: bool,
    table: &J,
    external_pack: Option<&trovepal_core::sim_pack::SimPack>,
    catalog: &[J],
    mod_cfg_entries: &[(String, String)],
) -> AutoInitPlan {
    let cfg_steps = build_mod_cfg_steps(mod_cfg_entries, catalog);
    let stem = swf_stem.to_ascii_lowercase();
    let has_external = external_pack.is_some_and(|p| p.scenes.contains_key(&stem));
    let has_builtin_hash = audit
        .and_then(|a| a["name"].as_str())
        .is_some_and(|n| table["scenes"].get(n).is_some());
    let has_builtin_stem = table["scenes"].get(&stem).is_some();

    if !simulate_enabled {
        return if has_external || has_builtin_hash || has_builtin_stem {
            AutoInitPlan::DisabledByUser
        } else if audit.is_some() {
            AutoInitPlan::NativeMatched
        } else {
            AutoInitPlan::NativeUnmatched
        };
    }

    // 1. External real-parameter simulation pack (validated against live catalog).
    if let Some(scene) = external_pack.and_then(|p| p.scenes.get(&stem)) {
        let filtered = filter_steps_for_catalog(&scene.steps, catalog);
        if !filtered.is_empty() {
            let steps = prepend_steps(&cfg_steps, &filtered);
            let vanilla_sim = audit.is_some_and(|a| a["simulated"] == true);
            return if vanilla_sim {
                AutoInitPlan::Simulated {
                    steps,
                    external: true,
                }
            } else {
                AutoInitPlan::ExternalReplay {
                    steps,
                    host_rules: scene.host_rules.clone(),
                }
            };
        }
    }

    // 2. Exact byte-hash verified vanilla auto-init policy.
    if let Some(audit) = audit {
        let plan = resolve_auto_init(Some(audit), true, table);
        if !matches!(plan, AutoInitPlan::NativeMatched | AutoInitPlan::NativeUnmatched) {
            return plan;
        }
    }

    // 3. Modded SWF fallback: reuse built-in stem steps ONLY via catalog signature check,
    //    never enabling host_scene.rs bytecode patching.
    if audit.is_none() {
        if let Some(entry) = table["scenes"].get(&stem) {
            if let Some(raw_steps) = entry.get("steps").and_then(J::as_array) {
                if raw_steps.len() <= 256 && raw_steps.iter().all(valid_step) {
                    let filtered = filter_steps_for_catalog(raw_steps, catalog);
                    if !filtered.is_empty() {
                        let with_cfg = !cfg_steps.is_empty();
                        let steps = prepend_steps(&cfg_steps, &filtered);
                        return AutoInitPlan::ModReplay { steps, with_cfg };
                    }
                }
            }
        }
    }

    // 4. ModCfg only (when SWF registers loadModConfiguration).
    if !cfg_steps.is_empty() {
        let mut steps = vec![json!({"advanceFrames": 2})];
        steps.extend(cfg_steps);
        steps.truncate(256);
        return AutoInitPlan::ModCfgOnly { steps };
    }

    if audit.is_some() {
        AutoInitPlan::NativeMatched
    } else {
        AutoInitPlan::NativeUnmatched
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
        AutoInitPlan::Simulated {
            steps,
            external: false,
        }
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
    use super::{resolve_auto_init, resolve_auto_init_full, AutoInitPlan, ReplayOrigin};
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

        // External pack + modded SWF + ModCfg resolution tests
        let catalog = vec![
            json!({"name": "loadModConfiguration", "params": [{"type":"String"},{"type":"String"}]}),
            json!({"name": "SET_MESSAGE", "params": [{"type":"String"},{"type":"String"}]}),
            json!({"name": "ADD_RESPONSE", "params": [{"type":"String"},{"type":"Boolean"}]}),
            json!({"name": "SETUP_COMPLETE", "params": []}),
        ];
        let mut ext = trovepal_core::sim_pack::SimPack::empty("test");
        ext.scenes.insert(
            "messagedialog".into(),
            trovepal_core::sim_pack::SimScene {
                swf: "messagedialog.swf".into(),
                captured_at: String::new(),
                steps: vec![
                    json!({"advanceFrames": 5}),
                    json!({"invoke": "SET_MESSAGE", "args": ["Real msg", ""]}),
                    json!({"invoke": "UNKNOWN_CB", "args": [1]}),
                    json!({"invoke": "SETUP_COMPLETE", "args": []}),
                ],
                host_rules: vec![json!({"name": "GetLocale", "value": "zh-cn"})],
            },
        );
        let cfg = vec![("list".to_string(), "a=1".to_string())];
        let mod_ext = resolve_auto_init_full(
            None,
            "messagedialog",
            true,
            table,
            Some(&ext),
            &catalog,
            &cfg,
        );
        assert!(!mod_ext.uses_simulation());
        assert_eq!(mod_ext.mode_label_key(), "modeExternalPack");
        assert!(mod_ext.steps().iter().any(|s| s["invoke"] == "loadModConfiguration"));
        assert!(mod_ext.steps().iter().any(|s| s["invoke"] == "SET_MESSAGE"));
        assert!(!mod_ext.steps().iter().any(|s| s["invoke"] == "UNKNOWN_CB"));
        assert_eq!(mod_ext.host_rules().len(), 1);

        let mod_fallback = resolve_auto_init_full(
            None,
            "messagedialog",
            true,
            table,
            None,
            &catalog,
            &cfg,
        );
        assert!(!mod_fallback.uses_simulation());
        assert_eq!(mod_fallback.mode_label_key(), "modeModReplayCfg");

        let cfg_only = resolve_auto_init_full(
            None,
            "unknownmod",
            true,
            table,
            None,
            &catalog,
            &cfg,
        );
        assert_eq!(cfg_only.mode_label_key(), "modeModCfg");
        assert_eq!(cfg_only.steps().len(), 2);

        let no_loader = resolve_auto_init_full(
            None,
            "unknownmod",
            true,
            table,
            None,
            &[json!({"name": "other", "params": []})],
            &cfg,
        );
        assert_eq!(no_loader, AutoInitPlan::NativeUnmatched);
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
