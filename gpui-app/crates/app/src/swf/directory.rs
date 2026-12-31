//! Static discovery and host encoding are separate from successful runtime calls.
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Support {
    Scalar,
    Manual,
    Limited,
    Blocked,
}

pub(super) fn supported(ty: &str) -> bool {
    complex(ty) || matches!(ty, "String" | "Boolean" | "Number" | "int" | "uint")
}

pub(super) fn support(meta: Option<&J>) -> Support {
    let Some(args) = meta.and_then(|m| m["params"].as_array()) else {
        return Support::Manual;
    };
    for (i, f) in args.iter().enumerate() {
        if i >= 32 || !supported(f["type"].as_str().unwrap_or("")) {
            return if args[i..].iter().all(|v| v.get("default").is_some()) {
                Support::Limited
            } else {
                Support::Blocked
            };
        }
    }
    Support::Scalar
}

pub(super) fn hint(ty: &str) -> Option<String> {
    match ty {
        "int" => Some("−2,147,483,648 … 2,147,483,647".into()),
        "uint" => Some("0 … 4,294,967,295".into()),
        "Number" => Some(label("finite")),
        _ => None,
    }
}

#[derive(Clone)]
struct Row {
    name: String,
    text: SharedString,
    signature: SharedString,
    search: String,
    status: Support,
}

pub(super) fn manual_reason(f: &J) -> Option<&'static str> {
    if f["ambiguous"] == true {
        Some("multipleBindings")
    } else if f["observed"] == true {
        Some("observedCall")
    } else {
        None
    }
}

// Only successful calls into the current movie are evidence. Do not infer a
// signature from one argument list or expose host callbacks as movie methods.
pub(super) fn remember(catalog: &mut Vec<J>, event: &J, session: u64) -> bool {
    if event["session"] != session
        || event["dir"] != "Rust → SWF"
        || event["status"] != 0
        || !event["error"].is_null()
    {
        return false;
    }
    let Some(name) = event["name"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains('\0'))
    else {
        return false;
    };
    if catalog.iter().any(|v| v["name"] == name)
        || catalog.iter().filter(|v| v["observed"] == true).count() >= 256
    {
        return false;
    }
    catalog.push(json!({"name":name,"observed":true,"params":null,"returns":"?"}));
    true
}

fn make_row(f: &J, pack: Option<&presets::Pack>) -> Row {
    let name = f["name"].as_str().unwrap_or_default().to_owned();
    let title = pack
        .and_then(|p| p.functions.get(&name))
        .filter(|d| d.matches(f))
        .map(|d| presets::tr(&d.title))
        .unwrap_or_default();
    let text = if title.is_empty() {
        name.clone()
    } else {
        format!("{title}  ·  {name}")
    };
    let signature = if let Some(params) = f["params"].as_array() {
        let args = params
            .iter()
            .map(|p| {
                let mut value = format!(
                    "{} {}",
                    p["type"].as_str().unwrap_or("?"),
                    p["name"].as_str().unwrap_or("?")
                );
                if let Some(d) = p.get("default") {
                    value.push_str(&format!(" = {d}"));
                }
                value
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("({args}) → {}", f["returns"].as_str().unwrap_or("?"))
    } else {
        label(manual_reason(f).unwrap_or("unknownSignature"))
    };
    let search = format!(
        "{text} {signature} {} {}",
        f["class"].as_str().unwrap_or_default(),
        f["method"].as_str().unwrap_or_default()
    )
    .to_lowercase();
    Row {
        name,
        text: text.into(),
        signature: signature.into(),
        search,
        status: support(Some(f)),
    }
}

#[derive(Default)]
pub(super) struct Directory {
    entries: Rc<Vec<Row>>,
    matches: Rc<Vec<usize>>,
}

impl Directory {
    pub(super) fn load(&mut self, catalog: &[J], pack: Option<&presets::Pack>) {
        self.entries = Rc::new(catalog.iter().map(|f| make_row(f, pack)).collect());
        self.filter("");
    }
    pub(super) fn filter(&mut self, query: &str) {
        let q = query.trim().to_lowercase();
        let mut matches: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.search.contains(&q).then_some(i))
            .collect();
        if !q.is_empty() {
            matches.sort_by_cached_key(|&i| {
                let n = self.entries[i].name.to_lowercase();
                (n != q, !n.starts_with(&q), !n.contains(&q))
            });
        }
        self.matches = Rc::new(matches);
    }
    pub(super) fn first(&self) -> Option<&str> {
        self.matches.first().map(|&i| self.entries[i].name.as_str())
    }
}

impl Inspector {
    pub(super) fn search_form(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let q = self.name.read(cx).value().trim().to_owned();
        let matches = self.directory.matches.clone();
        let rows = self.directory.entries.clone();
        let count = matches.len();
        let manual = !q.is_empty() && self.directory.first() != Some(q.as_str());
        let selected = self.selected.clone();
        let weak = cx.weak_entity();
        let palette = *p;
        let list = uniform_list(
            SharedString::from(format!("callbacks-{q}")),
            count,
            move |range, _, _| {
                range
                    .map(|i| {
                        let index = matches[i];
                        let entry = &rows[index];
                        let name = entry.name.clone();
                        let view = weak.clone();
                        let status = match entry.status {
                            Support::Scalar => "scalarArgs",
                            Support::Limited => "partialArgs",
                            Support::Manual => "manualArgs",
                            Support::Blocked => "viewOnly",
                        };
                        let line = v_flex()
                            .id(("callback", index))
                            .w_full()
                            .h_12()
                            .justify_center()
                            .px_2()
                            .rounded_md()
                            .when(name == selected, |e| e.bg(palette.accent_soft))
                            .hover(|e| e.bg(palette.hover))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(entry.text.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_color(if entry.status == Support::Scalar {
                                                palette.ink2
                                            } else {
                                                palette.warn
                                            })
                                            .child(label(status)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_color(palette.ink3)
                                    .child(entry.signature.clone()),
                            )
                            .on_click(move |_, w, cx| {
                                let _ = view.update(cx, |v, cx| v.select(name.clone(), w, cx));
                            });
                        crate::widgets::with_tip(
                            line,
                            format!("{} {}", entry.text, entry.signature),
                        )
                    })
                    .collect()
            },
        )
        .flex_1()
        .min_h_0()
        .w_full();
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.name).small().cleanable(true)),
                    )
                    .child(format!("{} / {}", count, self.catalog.len()))
                    .when(!self.selected.is_empty(), |e| {
                        e.child(
                            button("back")
                                .small()
                                .label(label("back"))
                                .render(p)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.browsing = false;
                                    cx.notify()
                                })),
                        )
                    }),
            )
            .when(count == 0 && self.ready, |e| {
                e.child(div().text_color(p.ink2).child(label("noMatches")))
            })
            .child(list)
            .when(manual, |e| {
                e.child(
                    button("manual-name")
                        .small()
                        .label(format!(
                            "{}  {}",
                            label("parse"),
                            q.chars().take(26).collect::<String>()
                        ))
                        .render(p)
                        .flex_none()
                        .on_click(cx.listener(move |v, _, w, cx| v.select(q.clone(), w, cx))),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{support, Directory, Support};
    use serde_json::json;
    #[test]
    fn modified_movie_does_not_inherit_original_semantics() {
        let f = json!({"name":"setGemKarma","params":[
            {"name":"startMs","type":"int"},{"name":"endMs","type":"int","default":100}
        ],"returns":"void"});
        let row = super::make_row(&f, None);
        assert_eq!(row.text.as_ref(), "setGemKarma");
        assert!(row.signature.contains("startMs"));
        assert!(row.signature.contains("endMs"));
    }
    #[test]
    fn remember_only_current_successful_movie_calls_once() {
        let mut rows = vec![];
        let mut trace = json!({"session":2,"dir":"Rust → SWF","name":"dynamic","status":0});
        assert!(!super::remember(&mut rows, &trace, 1));
        trace["status"] = json!(503);
        assert!(!super::remember(&mut rows, &trace, 2));
        trace["status"] = json!(0);
        trace["dir"] = json!("SWF → Rust");
        assert!(!super::remember(&mut rows, &trace, 2));
        trace["dir"] = json!("Rust → SWF");
        assert!(super::remember(&mut rows, &trace, 2));
        assert!(!super::remember(&mut rows, &trace, 2));
        assert_eq!(support(rows.first()), Support::Manual);
    }
    #[test]
    fn unsupported_optional_arguments_can_only_be_omitted() {
        assert_eq!(support(None), Support::Manual);
        assert_eq!(support(Some(&json!({"params":null}))), Support::Manual);
        assert_eq!(support(Some(&json!({"params":[]}))), Support::Scalar);
        assert_eq!(
            support(Some(&json!({"params":[{"type":"JSON"}]}))),
            Support::Blocked
        );
        assert_eq!(
            support(Some(
                &json!({"params":[{"type":"uint"},{"type":"MouseEvent","default":null}]})
            )),
            Support::Limited
        );
        let args = vec![json!({"type":"String"}); 33];
        assert_eq!(support(Some(&json!({"params":args}))), Support::Blocked);
    }
    #[test]
    fn generic_directory_preserves_names_and_prefers_exact_matches() {
        let mut d = Directory::default();
        let weather = json!({
            "name": "Weather",
            "class": "Sky",
            "params": [{"type":"int","name":"speed","default":1}]
        });
        let rows = [json!({"name":"setWeather","params":[]}), weather];
        d.load(&rows, None);
        for q in ["weather", "Sky", "speed", "int"] {
            d.filter(q);
            assert_eq!(d.first(), Some("Weather"));
        }
        d.filter("missing");
        assert_eq!(d.first(), None);
    }
}
