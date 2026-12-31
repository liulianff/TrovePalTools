//! Host rule drafts are kept apart from the snapshot running in the worker.
use super::*;
use iggy_preview::host_rules;

struct Draft {
    name: Entity<InputState>,
    args: Entity<InputState>,
    index: Entity<InputState>,
    state: Entity<InputState>,
    next: Entity<InputState>,
    value: Entity<InputState>,
    enabled: bool,
    text: bool,
    arg_text: bool,
    fields: Option<J>,
}
fn typed(raw: &str) -> Option<J> {
    if raw.trim().is_empty() {
        return None;
    }
    parse_complex("*", raw)
}
fn parse_text_arg(row: &mut J, index: &str, raw: &str) -> Result<(), String> {
    if index.trim().is_empty() {
        row["args"] = json!([raw]);
        Ok(())
    } else {
        parse_args(row, index, &json!(raw).to_string())
    }
}
fn parse_args(row: &mut J, index: &str, raw: &str) -> Result<(), String> {
    if !index.trim().is_empty() {
        let n = index
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=32).contains(n))
            .ok_or_else(|| label("hostBadIndex"))?;
        row["index"] = json!(n - 1);
        row["equals"] = typed(raw).ok_or_else(|| label("hostBadArg"))?;
    } else if !raw.trim().is_empty() {
        row["args"] = serde_json::from_str::<J>(raw)
            .ok()
            .filter(J::is_array)
            .ok_or_else(|| label("hostBadArgs"))?;
    }
    Ok(())
}
impl Draft {
    fn new(row: &J, w: &mut Window, cx: &mut Context<Inspector>) -> Self {
        let mut input = |value: String, hint: &str| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(value)
                    .placeholder(label(hint))
            })
        };
        let field = |k: &str| row[k].as_str().unwrap_or_default().to_owned();
        let index = row["index"]
            .as_u64()
            .map(|i| (i + 1).to_string())
            .unwrap_or_default();
        let arg_text = row["equals"]
            .as_str()
            .is_some_and(|s| !s.contains(['\n', '\r']));
        let args = if arg_text {
            field("equals")
        } else {
            row.get("equals")
                .or_else(|| row.get("args"))
                .map(json_text)
                .unwrap_or_default()
        };
        let text = row["value"]
            .as_str()
            .is_some_and(|s| !s.contains(['\n', '\r']));
        let val = if text {
            field("value")
        } else {
            row.get("value").map(json_text).unwrap_or_default()
        };
        Self {
            name: input(field("name"), "hostNameHint"),
            args: input(args, "hostArgsHint"),
            index: input(index, "hostIndexHint"),
            state: input(field("state"), "hostAny"),
            next: input(field("next"), "hostKeep"),
            value: input(val, "hostValueHint"),
            text,
            arg_text,
            enabled: row["enabled"] != false,
            fields: row.get("fields").cloned(),
        }
    }
    fn row(&self, cx: &App) -> Result<J, String> {
        let name = self.name.read(cx).value();
        if name.trim().is_empty() {
            return Err(label("hostNameHint"));
        }
        let value = self.value.read(cx).value();
        let result = if self.text {
            json!(value.to_string())
        } else {
            typed(&value).ok_or_else(|| label("hostValueHint"))?
        };
        let mut row = json!({"name":name.to_string(),"value":result});
        if !self.enabled {
            row["enabled"] = json!(false)
        }
        if let Some(f) = &self.fields {
            row["fields"] = f.clone()
        }
        for (key, entity) in [("state", &self.state), ("next", &self.next)] {
            let v = entity.read(cx).value();
            if !v.is_empty() {
                row[key] = json!(v.to_string())
            }
        }
        (if self.arg_text {
            parse_text_arg
        } else {
            parse_args
        })(
            &mut row,
            &self.index.read(cx).value(),
            &self.args.read(cx).value(),
        )?;
        Ok(row)
    }
}
#[derive(Default)]
pub(super) struct Host {
    pub applied: Vec<J>,
    pub state: String,
    rows: Vec<J>,
    at: usize,
    draft: Option<Draft>,
    editor: Option<Entity<EditorState>>,
    pub only: bool,
}
fn validate(rows: &[J]) -> Result<(), String> {
    if let Some(i) = rows.iter().position(|r| !host_rules::valid(r)) {
        return Err(format!("#{} · {}", i + 1, label("hostInvalid")));
    }
    if !host_rules::valid_list(rows) {
        return Err(label("hostLimit"));
    }
    Ok(())
}
impl Host {
    fn collect(&self, cx: &App) -> Result<Vec<J>, String> {
        let mut rows = if let Some(editor) = &self.editor {
            serde_json::from_str::<Vec<J>>(&editor.read(cx).value())
                .map_err(|e| format!("{} · {e}", label("invalid")))?
        } else {
            self.rows.clone()
        };
        if self.editor.is_none() {
            if let Some(d) = &self.draft {
                rows[self.at] = d.row(cx)?
            }
        }
        validate(&rows)?;
        Ok(rows)
    }
    fn open(&mut self, w: &mut Window, cx: &mut Context<Inspector>) {
        self.at = self.at.min(self.rows.len().saturating_sub(1));
        self.draft = self.rows.get(self.at).map(|r| Draft::new(r, w, cx));
        self.editor = None;
    }
    fn edit(
        &mut self,
        op: &str,
        seed: Option<J>,
        w: &mut Window,
        cx: &mut Context<Inspector>,
    ) -> Result<(), String> {
        if op == "hostReset" {
            self.rows = self.applied.clone();
            self.open(w, cx);
            return Ok(());
        }
        if op == "hostDelete" {
            if self.at < self.rows.len() {
                self.rows.remove(self.at);
            }
            self.open(w, cx);
            return Ok(());
        }
        let rows = self.collect(cx)?;
        match op {
            "hostJson" => {
                if self.editor.is_some() {
                    self.rows = rows;
                    self.open(w, cx)
                } else {
                    self.editor = Some(cx.new(|cx| {
                        EditorState::new(w, cx)
                            .default_value(serde_json::to_string_pretty(&rows).unwrap())
                    }))
                }
                return Ok(());
            }
            "hostApply" => {
                self.applied = rows.clone();
                self.rows = rows;
                return Ok(());
            }
            "hostAdd" => {
                if rows.len() >= host_rules::MAX_RULES {
                    return Err(label("hostLimit"));
                }
                self.rows = rows;
                self.at = self.rows.len();
                self.rows.push(seed.unwrap_or_else(|| json!({})));
            }
            "hostPrev" | "hostNext" => {
                self.rows = rows;
                if op == "hostPrev" {
                    self.at = self.at.saturating_sub(1)
                } else {
                    self.at += 1
                }
            }
            _ => return Err(label("invalid")),
        }
        self.open(w, cx);
        Ok(())
    }
}
pub(super) fn origin(v: &J) -> String {
    let src = match v["source"].as_str() {
        Some("自定义") => format!(
            "{} #{}",
            label("hostCustom"),
            v["rule"].as_u64().unwrap_or_default()
        ),
        Some("内置") => label("hostDefault"),
        Some("离线请求") => label("offlineRequest"),
        Some("动态宿主") => label("dynamicSource"),
        Some("离线通知") => label("offlineNotice"),
        Some("仅记录") => label("hostRecord"),
        Some("缺失") => label("hostMissing"),
        Some("本地预览") => label("hostLocal"),
        Some(other) => other.to_owned(),
        None => return String::new(),
    };
    let state = v["state"].as_str().unwrap_or("");
    let after = v["after"].as_str().unwrap_or("");
    if state != after {
        format!("{src} {state}→{after} · ")
    } else {
        format!("{src} · ")
    }
}
impl Inspector {
    pub(super) fn host_edit(
        &mut self,
        op: &str,
        seed: Option<J>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy() {
            return;
        }
        cx.notify();
        match self.host.edit(op, seed, w, cx) {
            Err(e) => self.fail(e),
            Ok(()) => {
                self.error = false;
                if op == "hostApply" {
                    self.reload_with(ReloadMode::Current, w, cx)
                } else {
                    self.status = label(if op == "hostReset" {
                        "hostResetDone"
                    } else {
                        "hostDraft"
                    })
                }
            }
        }
    }
    pub(super) fn host_form(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let h = &self.host;
        let raw = h.editor.is_some();
        let btn = |op: &'static str,
                   text: String,
                   disabled: bool,
                   primary: bool,
                   cx: &mut Context<Self>| {
            let b = button(op)
                .small()
                .label(text)
                .disabled(disabled || self.busy());
            (if primary { b.primary() } else { b })
                .render(p)
                .on_click(cx.listener(move |v, _, w, cx| v.host_edit(op, None, w, cx)))
        };
        let mut panel = v_flex().flex_1().min_h_0().gap_1().child(
            h_flex()
                .gap_1()
                .flex_none()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_color(p.accent_text)
                        .child(format!(
                            "{} {} · {} {}",
                            label("hostState"),
                            h.state,
                            label("hostActive"),
                            h.applied.iter().filter(|r| r["enabled"] != false).count()
                        )),
                )
                .child(btn(
                    "hostJson",
                    if raw {
                        label("hostVisual")
                    } else {
                        "JSON".into()
                    },
                    false,
                    false,
                    cx,
                ))
                .child(btn("hostReset", label("hostReset"), false, false, cx))
                .child(btn("hostApply", label("apply"), false, true, cx)),
        );
        if let Some(e) = &h.editor {
            return panel
                .child(div().text_color(p.ink3).child(label("ruleHelp")))
                .child(div().flex_1().min_h_0().child(Editor::new(e).h_full()))
                .into_any_element();
        }
        let mut tools = h_flex().gap_1().flex_none().child(btn(
            "hostAdd",
            label("hostAdd"),
            h.rows.len() >= host_rules::MAX_RULES,
            false,
            cx,
        ));
        if let Some(d) = &h.draft {
            tools = tools
                .child(btn("hostPrev", "‹".into(), h.at == 0, false, cx))
                .child(format!("{} / {}", h.at + 1, h.rows.len()))
                .child(btn(
                    "hostNext",
                    "›".into(),
                    h.at + 1 >= h.rows.len(),
                    false,
                    cx,
                ))
                .child(div().flex_1())
                .child(toggle(
                    p,
                    "host-enabled",
                    d.enabled,
                    false,
                    false,
                    |v: &mut Self, on, cx| {
                        if let Some(d) = &mut v.host.draft {
                            d.enabled = on
                        }
                        cx.notify()
                    },
                    cx,
                ))
                .child(label("hostEnabled"))
                .child(btn("hostDelete", label("hostDelete"), false, false, cx));
        }
        panel = panel.child(tools);
        let Some(d) = &h.draft else {
            return panel
                .child(div().p_2().text_color(p.ink2).child(label("hostEmpty")))
                .into_any_element();
        };
        let field = |key: &str, e: &Entity<InputState>| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_color(p.ink2).child(label(key)))
                .child(Input::new(e).small())
        };
        let mut shortcuts = h_flex().gap_1().flex_none().flex_wrap();
        for (i, raw) in ["true", "false", "null", "undefined", "{}", "[]"]
            .into_iter()
            .enumerate()
        {
            shortcuts = shortcuts.child(
                button(("host-literal", i))
                    .small()
                    .label(raw)
                    .render(p)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if let Some(d) = &mut v.host.draft {
                            d.text = false;
                            d.value.update(cx, |f, cx| f.set_value(raw, w, cx));
                            cx.notify()
                        }
                    })),
            );
        }
        let mut form = v_flex()
            .id("host-fields")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_1()
            .p_1()
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(field("hostName", &d.name))
                    .child(field("hostIndex", &d.index)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .text_color(p.ink2)
                            .child(label(if d.arg_text { "hostSingle" } else { "hostArgs" })),
                    )
                    .child(toggle(
                        p,
                        "host-arg-text",
                        d.arg_text,
                        false,
                        false,
                        |v: &mut Self, on, cx| {
                            if let Some(d) = &mut v.host.draft {
                                d.arg_text = on
                            }
                            cx.notify()
                        },
                        cx,
                    ))
                    .child(label("hostText")),
            )
            .child(Input::new(&d.args).small())
            .child(
                h_flex()
                    .gap_2()
                    .flex_none()
                    .child(field("hostBefore", &d.state))
                    .child(field("hostAfter", &d.next)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_none()
                    .child(div().flex_1().text_color(p.ink2).child(label("hostValue")))
                    .child(toggle(
                        p,
                        "host-text",
                        d.text,
                        false,
                        false,
                        |v: &mut Self, on, cx| {
                            if let Some(d) = &mut v.host.draft {
                                d.text = on
                            }
                            cx.notify()
                        },
                        cx,
                    ))
                    .child(label("hostText")),
            )
            .child(Input::new(&d.value).small())
            .child(shortcuts);
        if d.fields.is_some() {
            form = form.child(div().text_color(p.ink3).child(label("hostShape")))
        }
        panel.child(form).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_args, typed, validate};
    use serde_json::{json, Value};
    #[test]
    fn form_distinguishes_any_empty_array_and_null() {
        let mut r = json!({"name":"Lookup","value":false});
        parse_args(&mut r, "", "").unwrap();
        assert!(r.get("args").is_none());
        parse_args(&mut r, "", "[]").unwrap();
        assert_eq!(r["args"], json!([]));
        assert!(parse_args(&mut r, "", "null").is_err());
        let mut r = json!({"name":"Lookup","value":true});
        parse_args(&mut r, "1", "null").unwrap();
        assert_eq!(r["index"], 0);
        assert_eq!(r.get("equals"), Some(&Value::Null));
        assert!(parse_args(&mut r, "0", "1").is_err());
        assert!(parse_args(&mut r, "33", "1").is_err());
        validate(&[r]).unwrap();
        let mut t = json!({"name":"f","value":null});
        super::parse_text_arg(&mut t, "", "false").unwrap();
        assert_eq!(t["args"], json!(["false"]));
        let mut t = json!({"name":"f","value":null});
        super::parse_text_arg(&mut t, "2", "中文").unwrap();
        assert_eq!(t["index"], 1);
        assert_eq!(t["equals"], "中文");
    }
    #[test]
    fn host_values_preserve_types() {
        assert_eq!(typed("undefined"), Some(json!({"$iggy":"undefined"})));
        assert_eq!(typed("false"), Some(json!(false)));
        assert_eq!(typed("\"false\""), Some(json!("false")));
        assert_eq!(typed("42"), Some(json!(42)));
        assert!(typed("").is_none());
        assert!(validate(&[
            json!({"name":"Lookup","value":null,"args":[],"state":"start","next":"done"})
        ])
        .is_ok());
    }
}
