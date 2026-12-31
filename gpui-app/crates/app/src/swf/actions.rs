use super::*;
use presets::{tr, Flow, Pack};
use std::io::{Read, Write};

pub(super) fn label(k: &str) -> String {
    t(&format!("swf.live.{k}"))
}
pub(super) fn kind(ty: &str) -> String {
    label(match ty {
        "String" => "typeString",
        "Boolean" => "typeBool",
        "int" => "typeInt",
        "uint" => "typeUint",
        "Number" => "typeNumber",
        "JSON" => "typeJson",
        "Array" => "arrayValue",
        "Object" => "objectValue",
        "*" => "anyValue",
        _ => return ty.into(),
    })
}

fn read_pack(path: &std::path::Path) -> Result<Pack, String> {
    let mut raw = String::new();
    fs::File::open(path)
        .and_then(|f| f.take(presets::LIMIT as u64 + 1).read_to_string(&mut raw))
        .map_err(|e| e.to_string())?;
    Pack::parse(&raw)
}
fn write_pack(path: &std::path::Path, pack: &Pack) -> Result<(), String> {
    let mut localized = serde_json::to_value(pack).map_err(|e| e.to_string())?;
    // Resolve only presentation strings. Never translate literal invocation data.
    let translate = |v: &mut J| {
        if let Some(s) = v.as_str() {
            *v = J::String(tr(s))
        }
    };
    for f in localized["functions"].as_object_mut().unwrap().values_mut() {
        for k in ["title", "description"] {
            translate(&mut f[k])
        }
        for k in ["labels", "help"] {
            for v in f[k].as_array_mut().unwrap() {
                translate(v)
            }
        }
    }
    for g in localized["groups"].as_array_mut().unwrap() {
        translate(&mut g["hint"]);
        for f in g["fields"].as_array_mut().unwrap() {
            translate(&mut f["label"]);
            translate(&mut f["placeholder"])
        }
        for a in g["actions"].as_array_mut().unwrap() {
            translate(&mut a["label"])
        }
    }
    let pack = &localized;
    let mut bytes = serde_json::to_vec_pretty(pack).map_err(|e| e.to_string())?;
    if bytes.len() > presets::LIMIT {
        bytes = serde_json::to_vec(pack).map_err(|e| e.to_string())?;
    }
    if bytes.len() > presets::LIMIT {
        return Err(label("badLimit"));
    }
    fs::File::create_new(path)
        .and_then(|mut f| f.write_all(&bytes))
        .map_err(|e| e.to_string())
}
impl Inspector {
    pub(super) fn quick_inputs(
        pack: &Pack,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> HashMap<String, Entity<InputState>> {
        let mut inputs = HashMap::new();
        for (i, g) in pack.groups.iter().enumerate() {
            for f in &g.fields {
                let input = cx.new(|cx| {
                    InputState::new(w, cx)
                        .default_value(f.value.clone())
                        .placeholder(tr(&f.placeholder))
                });
                cx.subscribe_in(&input, w, move |v, _, e, _, cx| {
                    if let InputEvent::PressEnter {
                        secondary: false, ..
                    } = e
                    {
                        v.run_quick(i, 0, cx)
                    }
                })
                .detach();
                inputs.insert(f.id.clone(), input);
            }
        }
        inputs
    }
    pub(super) fn busy(&self) -> bool {
        !self.ready
            || self.pending.is_some()
            || self.replay.is_some()
            || self.awaiting_execute.is_some()
    }
    pub(super) fn activate_chat(&self) {
        // Direct stage focus remains independent of the user-supplied preset.
        if self.busy() {
            return;
        }
        let accepts = |name: &str, ty: &str| {
            self.catalog.iter().any(|f| {
                f["name"] == name
                    && f["params"][0]["type"] == ty
                    && f["params"]
                        .as_array()
                        .is_some_and(|ps| ps.iter().skip(1).all(|p| p.get("default").is_some()))
            })
        };
        if !self.chat_has_tab && accepts("addTab", "String") {
            self.send(json!({"op":"invoke","name":"addTab","args":["General"]}));
        }
        if !self.chat_active && accepts("onSetActive", "Boolean") {
            self.send(json!({"op":"invoke","name":"onSetActive","args":[true]}));
        }
    }
    pub(super) fn definition(&self, name: &str) -> Option<&presets::Function> {
        if !self.enabled_pack || (!self.movie.original && !self.imported) {
            return None;
        }
        let d = self.pack.functions.get(name)?;
        self.catalog
            .iter()
            .any(|f| f["name"] == name && d.matches(f))
            .then_some(d)
    }
    fn run_quick(&mut self, i: usize, j: usize, cx: &mut Context<Self>) {
        if self.busy() || !self.enabled_pack {
            return;
        }
        let a = &self.pack.groups[i].actions[j];
        let flow = self.pack.prepare(
            a,
            &self.catalog,
            self.movie.original,
            self.chat_has_tab,
            self.chat_active,
            |id| self.quick[id].read(cx).value().to_string(),
        );
        match flow {
            Ok(flow) => self.dispatch(flow),
            Err(e) => self.fail(e),
        }
        cx.notify()
    }
    fn dispatch(&mut self, flow: Flow) {
        let next = &flow.calls[0];
        let fields = next
            .expect
            .as_ref()
            .filter(|v| !self.full && (v.is_object() || v.is_array()))
            .cloned()
            .unwrap_or(J::Null);
        self.call_with_fields(&next.name, next.args.clone(), fields);
        self.flow = Some(flow)
    }
    pub(super) fn advance_flow(
        &mut self,
        mut flow: Flow,
        v: &J,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = flow.calls.pop_front().unwrap();
        if v["name"] != step.name || step.expect.as_ref().is_some_and(|x| !same(x, &v["result"])) {
            return self.fail(format!(
                "{} · {} → {}",
                label("readMismatch"),
                step.name,
                show(v)
            ));
        }
        if let Some(cb) = step
            .expect_callback
            .filter(|n| !presets::observed_callback(&self.records, v, n))
        {
            return self.fail(format!(
                "{} · {} → {}",
                label("missingCallback"),
                step.name,
                cb
            ));
        }
        if let Some(id) = step.fill {
            let text = v["result"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| json_text(&v["result"]));
            self.quick[&id].update(cx, |f, cx| f.set_value(text, w, cx));
        }
        if !flow.calls.is_empty() {
            return self.dispatch(flow);
        }
        if let Some(cb) = flow.callback {
            let Some(text) = v["result"].as_str().filter(|s| !s.trim().is_empty()) else {
                return self.fail(label("emptyText"));
            };
            self.awaiting_execute = Some((cb, text.to_owned(), Instant::now()));
            self.status = label("waitingExecute");
            for kind in ["keyDown", "keyUp"] {
                self.send(json!({"op":"input","kind":kind,"code":13}));
            }
        } else {
            self.status = format!(
                "{} · {} → {}",
                label(if step.expect.is_some() {
                    "verifiedPack"
                } else {
                    "done"
                }),
                step.name,
                show(v)
            );
        }
    }
    fn change_pack(&mut self, op: &'static str, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        cx.notify();
        let input = self.pack_path.read(cx).value();
        if input.trim().is_empty() && matches!(op, "importPack" | "exportPack") {
            let open = (op == "importPack").then(|| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(label(op).into()),
                })
            });
            let save = (op == "exportPack").then(|| {
                cx.prompt_for_new_path(
                    &std::env::var_os("USERPROFILE")
                        .map(PathBuf::from)
                        .unwrap_or_else(std::env::temp_dir),
                    Some(&format!("{}.json", self.movie.display_scene())),
                )
            });
            cx.spawn_in(w, async move |this, cx| {
                let selected = if let Some(dialog) = open {
                    dialog
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                        .and_then(|mut v| v.pop())
                } else if let Some(dialog) = save {
                    dialog.await.ok().and_then(Result::ok).flatten()
                } else {
                    None
                };
                if let Some(mut path) = selected {
                    if op == "exportPack" && path.extension().is_none() {
                        path.set_extension("json");
                    }
                    let _ = this.update_in(cx, |v, w, cx| {
                        v.pack_path.update(cx, |s, cx| {
                            s.set_value(path.to_string_lossy().to_string(), w, cx)
                        });
                        v.change_pack(op, w, cx);
                        v.pack_path.update(cx, |s, cx| s.set_value("", w, cx));
                    });
                }
            })
            .detach();
            return;
        }
        let path = PathBuf::from(input.trim().trim_matches('"'));
        if matches!(op, "importPack" | "exportPack")
            && (!path.is_absolute()
                || !path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("json")))
        {
            return self.fail(label("pathPack"));
        }
        self.error = false;
        if op == "exportPack" {
            match write_pack(&path, &self.pack) {
                Ok(()) => self.status = format!("{} · {}", label("exportedPack"), path.display()),
                Err(e) => self.fail(e),
            }
            return;
        }
        if op == "togglePack" {
            self.enabled_pack = !self.enabled_pack
        } else {
            let pack = if op == "importPack" {
                match read_pack(&path) {
                    Ok(pack) => pack,
                    Err(e) => return self.fail(e),
                }
            } else {
                self.movie.initial_pack()
            };
            self.imported = op == "importPack";
            self.enabled_pack = true;
            self.quick = Self::quick_inputs(&pack, w, cx);
            self.pack = pack;
        }
        self.refresh_directory(cx);
        self.selected.clear();
        self.fields.clear();
        self.browsing = true;
        self.status = if self.enabled_pack {
            self.pack.name.clone()
        } else {
            label("disabledPack")
        };
    }
    pub(super) fn refresh_directory(&mut self, cx: &App) {
        let defs =
            (self.enabled_pack && (self.movie.original || self.imported)).then_some(&self.pack);
        self.directory.load(&self.catalog, defs);
        self.directory.filter(&self.name.read(cx).value());
    }
    pub(super) fn quick_form(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = v_flex()
            .id("quick-actions")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_1()
            .p_1();
        let mut bar = h_flex().flex_wrap().gap_1().flex_none();
        for op in ["importPack", "exportPack", "resetPack", "togglePack"] {
            let key = if op == "togglePack" {
                if self.enabled_pack {
                    "disablePack"
                } else {
                    "enablePack"
                }
            } else {
                op
            };
            bar = bar.child(
                button(op)
                    .small()
                    .disabled(self.busy())
                    .label(label(key))
                    .render(p)
                    .on_click(cx.listener(move |v, _, w, cx| v.change_pack(op, w, cx))),
            );
        }
        body = body
            .child(bar)
            .child(Input::new(&self.pack_path).small().cleanable(true));
        if !self.enabled_pack {
            return body.child(label("disabledPack"));
        }
        let mismatches = self
            .pack
            .functions
            .iter()
            .filter(|(n, d)| {
                !self
                    .catalog
                    .iter()
                    .any(|f| f["name"] == **n && d.matches(f))
            })
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>();
        body = body.child(div().text_color(p.ink2).child(format!(
            "{} · {} {}/{}",
            self.pack.name,
            label("matchedPack"),
            self.pack.functions.len() - mismatches.len(),
            self.pack.functions.len()
        )));
        if self.imported || !self.movie.original {
            body = body.child(div().text_color(p.warn).child(label(if self.imported {
                "userPack"
            } else {
                "presetWarning"
            })))
        }
        if !mismatches.is_empty() {
            body = body.child(div().flex_none().text_color(p.warn).child(format!(
                "{} · {}",
                label("incompatible"),
                mismatches.join(", ")
            )))
        }
        if self.pack.groups.is_empty() {
            body = body.child(div().text_color(p.ink2).child(label("noPack")))
        }
        for (i, g) in self.pack.groups.iter().enumerate() {
            let mut block = v_flex()
                .flex_none()
                .gap_1()
                .border_t_1()
                .border_color(p.line)
                .pt_1();
            if g.fields.len() != 1 && !g.hint.is_empty() {
                block = block.child(div().text_color(p.ink2).child(tr(&g.hint)))
            }
            for pair in g.fields.chunks(2) {
                let mut row = h_flex().gap_2();
                for f in pair {
                    row = row.child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .gap_1()
                            .child(div().text_color(p.ink2).child(
                                if g.fields.len() == 1 && !g.hint.is_empty() {
                                    format!("{} · {}", tr(&f.label), tr(&g.hint))
                                } else {
                                    tr(&f.label)
                                },
                            ))
                            .child(Input::new(&self.quick[&f.id]).small()),
                    );
                }
                block = block.child(row)
            }
            let mut buttons = h_flex().gap_1().flex_wrap();
            for (j, a) in g.actions.iter().enumerate() {
                let mismatch = self.pack.mismatch(a, &self.catalog);
                let hint = if let Some(n) = mismatch {
                    format!("{} · {n}", label("incompatible"))
                } else {
                    a.steps
                        .iter()
                        .map(|s| s.invoke.as_str())
                        .collect::<Vec<_>>()
                        .join(" → ")
                };
                let b = button(("pack-action", i * 8 + j))
                    .small()
                    .label(tr(&a.label))
                    .tip(hint)
                    .disabled(self.busy() || mismatch.is_some() || a.disabled);
                buttons = buttons.child(
                    (if i + j == 0 { b.primary() } else { b })
                        .render(p)
                        .on_click(cx.listener(move |v, _, _, cx| v.run_quick(i, j, cx))),
                );
            }
            block = block.child(buttons);
            if g.percent {
                let a = &g.actions[0];
                let mut row = h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(div().text_color(p.ink3).child(label("percentPreset")));
                for percent in [0usize, 25, 50, 75, 100] {
                    row = row.child(
                        button(("percent", i * 101 + percent))
                            .small()
                            .label(format!("{percent}%"))
                            .disabled(
                                self.busy()
                                    || a.disabled
                                    || self.pack.mismatch(a, &self.catalog).is_some(),
                            )
                            .render(p)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                let fields = &v.pack.groups[i].fields;
                                let Ok(max) = v.quick[&fields[1].id]
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .parse::<i32>()
                                else {
                                    v.fail(label("badProgress"));
                                    cx.notify();
                                    return;
                                };
                                let value = (i64::from(max) * percent as i64 + 50) / 100;
                                v.quick[&fields[0].id]
                                    .update(cx, |f, cx| f.set_value(value.to_string(), w, cx));
                                v.run_quick(i, 0, cx)
                            })),
                    );
                }
                block = block.child(row);
            }
            body = body.child(block)
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::{presets, read_pack, stage_key_code, write_pack};
    use serde_json::json;
    #[test]
    fn stage_keys_are_not_ascii_control_aliases() {
        assert_eq!(stage_key_code("enter"), Some(13));
        assert_eq!(stage_key_code("home"), Some(36));
        assert_eq!(stage_key_code("z"), Some(90));
        assert_eq!(stage_key_code("f12"), Some(123));
        assert_eq!(stage_key_code("no-such-key"), None);
        assert_ne!(stage_key_code(";"), Some(59));
    }
    #[test]
    fn file_import_export_refuses_overwrite() {
        let path = std::env::temp_dir().join(format!(
            "preset-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write_pack(&path, &presets::builtin("chat")).unwrap();
        assert!(write_pack(&path, &presets::builtin("gems")).is_err());
        let pack = read_pack(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(pack.name, "chat");
        assert_eq!(
            pack.functions["setInput"].example,
            Some(vec![json!("你好 Trove")])
        );
    }
}
