//! Offline audit data is keyed by exact bytes, independent of worker scene selection.
use super::*;
pub(super) fn lookup(bytes: &[u8]) -> Option<&'static J> {
    static REPORT: std::sync::OnceLock<J> = std::sync::OnceLock::new();
    let data = REPORT.get_or_init(|| {
        serde_json::from_str(include_str!("compatibility.json")).expect("embedded SWF audit")
    });
    data.get(iggy_preview::embedded::hash(bytes))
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
    #[test]
    fn recorded_diagnostics_are_bounded() {
        let mut r = super::Replay {
            baseline: vec![serde_json::json!(["SWF → Rust", "GetData", "missing"])],
            diagnostics: 0,
            steps: Default::default(),
            index: 0,
            wait: 0,
            expected: None,
        };
        let mut v = serde_json::json!({"dir":"SWF → Rust","name":"GetData","source":"规则","error":"missing"});
        assert!(!r.accept_diagnostic(&v));
        v["source"] = "缺失".into();
        assert!(r.accept_diagnostic(&v));
        assert!(!r.accept_diagnostic(&v));
        assert_eq!(r.diagnostics, 1);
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
