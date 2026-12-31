//! One entity per selected document. Its private mailbox cannot deliver to another view.
use super::*;
use crate::{
    theme::Palette,
    widgets::{button, toggle},
};
use serde_json::{json, Value as J};
use std::{cell::Cell, fs};
#[path = "actions.rs"]
mod actions;
#[path = "compatibility.rs"]
mod compatibility;
#[path = "directory.rs"]
mod directory;
#[path = "host.rs"]
mod host;
#[path = "presets.rs"]
mod presets;
use directory::Support;
#[path = "transport.rs"]
mod transport;
use actions::label;
use iggy_preview::values::{same, undefined, valid as valid_value};
use transport::Connection;

#[derive(Clone)]
pub(super) struct Movie {
    scene: &'static str,
    rule_scene: String,
    file_name: String,
    swf_stem: String,
    tmod_base: Option<String>,
    original: bool,
    audit: Option<&'static J>,
    size: (u32, u32),
    bytes: Arc<[u8]>,
}
impl Movie {
    pub(super) fn from_bytes(name: &str, b: &[u8], tmod_base: Option<String>) -> Option<Self> {
        use iggy_preview::embedded::{eligible, identify};
        if !eligible(b) {
            return None;
        }
        // A filename only selects a preset. All movies use the same sandbox.
        let pinned = identify(b);
        let lower = name.to_ascii_lowercase();
        let swf_stem = std::path::Path::new(&lower)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&lower)
            .to_owned();
        let scene = pinned.unwrap_or(match lower.as_str() {
            "chat.swf" => "chat",
            "gems.swf" => "gems",
            "compass.swf" => "compass",
            "armorhud.swf" => "armorhud",
            "playerhud.swf" => "playerhud",
            "shortcuttray.swf" => "shortcuttray",
            _ => "custom",
        });
        let audit = compatibility::lookup(b);
        Some(Self {
            rule_scene: audit
                .and_then(|a| a["name"].as_str())
                .unwrap_or_else(|| template_scene(name, scene))
                .to_owned(),
            file_name: name.to_owned(),
            swf_stem,
            tmod_base,
            audit,
            scene,
            original: pinned.is_some() || audit.is_some(),
            size: iggy_preview::embedded::movie_size(scene, b),
            bytes: b.into(),
        })
    }
}
struct Field {
    label: String,
    ty: String,
    value: Entity<InputState>,
    boolean: bool,
    enabled: bool,
    default: Option<J>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayOrigin {
    Auto,
    Manual,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReloadMode {
    Current,
    Native,
    ManualReplay,
}
struct Replay {
    origin: ReplayOrigin,
    baseline: Vec<J>,
    diagnostics: usize,
    steps: VecDeque<J>,
    index: usize,
    total: usize,
    expected: Option<J>,
    wait: usize,
}
fn build_replay(steps: VecDeque<J>, baseline: Vec<J>, origin: ReplayOrigin) -> Result<Replay, String> {
    if steps.is_empty() || steps.len() > 256 || !steps.iter().all(valid_step) {
        return Err(t("swf.live.invalid"));
    }
    let total = steps.len();
    Ok(Replay {
        origin,
        baseline,
        diagnostics: 0,
        steps,
        index: 0,
        total,
        expected: None,
        wait: 0,
    })
}
fn replay_failure_outcome(
    origin: ReplayOrigin,
    index: usize,
    msg: &str,
) -> (bool, bool, &'static str, String) {
    if origin == ReplayOrigin::Auto {
        (
            true,
            false,
            "resume",
            format!("{} · {msg}", t("swf.live.autoInitFailed")),
        )
    } else {
        (false, false, "capture", format!("#{index} · {msg}"))
    }
}
fn is_duplicate_ready(ready: bool, ready_session: u64, session: u64) -> bool {
    ready && ready_session == session
}
fn record_perf_time(scene: &str, session: u64, kind: &str, ms: u64) {
    if std::env::var_os("TROVEPAL_SWF_PERF").is_some() {
        eprintln!("SWFTIME scene={scene} session={session} {kind}={ms}");
    }
}
impl Replay {
    fn accept_diagnostic(&mut self, v: &J) -> bool {
        if !(v["dir"] == "Iggy" && v["name"] == "warning"
            || v["dir"] == "SWF → Rust" && v["source"] == "缺失")
        {
            return false;
        }
        let signature = json!([v["dir"], v["name"], v["error"]]);
        let Some(index) = self.baseline.iter().position(|d| *d == signature) else {
            return false;
        };
        self.baseline.swap_remove(index);
        self.diagnostics += 1;
        true
    }
}
pub(super) struct Inspector {
    movie: Movie,
    dir: Option<PathBuf>,
    shared_world: Arc<std::sync::Mutex<J>>,
    shared_events: Arc<std::sync::Mutex<Vec<J>>>,
    console: bool,
    chinese: bool,
    textures: bool,
    simulate_enabled: bool,
    auto_attempted: bool,
    auto_failed: bool,
    ready_session: u64,
    debug_open: bool,
    log_open: bool,
    status_is_ready: bool,
    external_pack: Option<trovepal_core::sim_pack::SimPack>,
    mod_cfg_entries: Vec<(String, String)>,
    active_host_rules: Vec<J>,
    sim_pack_url: Entity<InputState>,
    sim_pack_anon: Entity<InputState>,
    sim_pack_busy: bool,
    open_started: Instant,
    first_frame_ms: Option<u64>,
    init_done_ms: Option<u64>,
    wake: async_channel::Sender<()>,
    link: Option<Connection>,
    ready: bool,
    full: bool,
    adapter_error: Option<String>,
    paused: bool,
    hidden: bool,
    session: u64,
    number: u64,
    frame: Option<Arc<RenderImage>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    active: bool,
    native_size: bool,
    tab: usize,
    quick: HashMap<String, Entity<InputState>>,
    pack: presets::Pack,
    pack_path: Entity<InputState>,
    imported: bool,
    enabled_pack: bool,
    browsing: bool,
    directory: directory::Directory,
    flow: Option<presets::Flow>,
    awaiting_execute: Option<(String, String, Instant)>,
    all_events: bool,
    invalid_field: Option<usize>,
    catalog: Vec<J>,
    chat_has_tab: bool,
    chat_active: bool,
    name: Entity<InputState>,
    selected: String,
    fields: Vec<Field>,
    projection: Entity<InputState>,
    host: host::Host,
    plan: Entity<EditorState>,
    rules_editor: Option<Entity<EditorState>>,
    rules_list: bool,
    world_inputs: Option<[Entity<InputState>; 2]>,
    records: VecDeque<J>,
    lost: u64,
    status: String,
    error: bool,
    request: u64,
    pending: Option<u64>,
    replay: Option<Replay>,
    started: Instant,
}
fn preset(scene: &str) -> J {
    serde_json::from_str::<J>(include_str!("replays.json")).unwrap()[scene].take()
}
fn complex(ty: &str) -> bool {
    matches!(ty, "Object" | "Array" | "*")
}
fn parse_complex(ty: &str, text: &str) -> Option<J> {
    let v = if text.trim() == "undefined" {
        json!({"$iggy":"undefined"})
    } else {
        serde_json::from_str(text).ok()?
    };
    (valid_value(&v) && (ty != "Array" || v.is_array() || v.is_null() || undefined(&v)))
        .then_some(v)
}
fn projection(s: &str) -> Option<J> {
    let s = s.trim();
    if s.is_empty() {
        return Some(J::Null);
    }
    if s.starts_with(['{', '[']) {
        return parse_complex("*", s);
    }
    if s.len() > 24576 {
        return None;
    }
    let mut fields = json!({});
    for (i, path) in s.split(',').enumerate() {
        if i >= 256 || path.split('.').count() > 8 {
            return None;
        }
        let mut obj = &mut fields;
        for k in path.split('.').map(str::trim) {
            if k.is_empty() {
                return None;
            }
            if obj.is_null() {
                *obj = json!({});
            }
            obj = &mut obj[k];
        }
    }
    valid_value(&fields).then_some(fields)
}
fn json_text(v: &J) -> String {
    if undefined(v) {
        "undefined".to_string()
    } else {
        v.to_string()
    }
}
fn show(v: &J) -> String {
    if let Some(error) = v["error"].as_str() {
        if let Some(code) = v["status"].as_i64() {
            format!("{code} {error}")
        } else {
            format!("{} · {error}", json_text(&v["result"]))
        }
    } else if v["result"]["$iggy"] == "Object" {
        label("needsKeys")
    } else if v["tag"] == 1 && v["result"]["type"] == "void" {
        "void".into()
    } else {
        json_text(&v["result"])
    }
}
// GPUI supplies logical key names and committed text separately. Never treat
// a punctuation character's ASCII value as a Windows virtual-key code.
fn stage_key_code(key: &str) -> Option<i32> {
    Some(match key {
        "enter" => 13,
        "backspace" => 8,
        "tab" => 9,
        "space" => 32,
        "escape" => 27,
        "pageup" => 33,
        "pagedown" => 34,
        "end" => 35,
        "home" => 36,
        "left" => 37,
        "up" => 38,
        "right" => 39,
        "down" => 40,
        "insert" => 45,
        "delete" => 46,
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
            i32::from(k.as_bytes()[0].to_ascii_uppercase())
        }
        k if k.starts_with('f') && k[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => {
            111 + k[1..].parse::<i32>().ok()?
        }
        #[cfg(windows)]
        k if k.len() == 1 && k.is_ascii() => {
            #[link(name = "user32")]
            unsafe extern "system" {
                fn VkKeyScanW(ch: u16) -> i16;
            }
            // The low byte is the VK in the current keyboard layout.
            let mapped = unsafe { VkKeyScanW(u16::from(k.as_bytes()[0])) };
            if mapped == -1 {
                return None;
            }
            i32::from(mapped & 0xff)
        }
        _ => return None,
    })
}
impl Inspector {
    pub(super) fn new(
        movie: Movie,
        dir: Option<PathBuf>,
        shared_world: Arc<std::sync::Mutex<J>>,
        shared_events: Arc<std::sync::Mutex<Vec<J>>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        cx.on_blur(&focus, w, |this, _, _| {
            this.send(json!({"op":"input","kind":"blur"}))
        })
        .detach();
        cx.on_release_in(w, |this, w, _| {
            this.link.take();
            if this.frame.is_some() {
                this.release(w);
                // Let the swap chain retire the last preview texture even if
                // the user leaves the static document untouched after stop.
                w.on_next_frame(|w, _| {
                    w.refresh();
                    w.on_next_frame(|w, _| w.refresh());
                });
            }
        })
        .detach();
        let pack = movie.initial_pack();
        let quick = Self::quick_inputs(&pack, w, cx);
        let pack_path = cx.new(|cx| InputState::new(w, cx).placeholder(label("pathPack")));
        let name = cx.new(|cx| InputState::new(w, cx).placeholder(label("choose")));
        cx.subscribe_in(&name, w, |v, _, event, w, cx| {
            if let InputEvent::PressEnter {
                secondary: false, ..
            } = event
            {
                let typed = v.name.read(cx).value().trim().to_owned();
                let name = v.directory.first().map(str::to_owned).unwrap_or(typed);
                if !name.is_empty() {
                    v.select(name, w, cx)
                }
            }
        })
        .detach();
        cx.subscribe(&name, |v, input, e, cx| {
            if matches!(e, InputEvent::Change) {
                v.directory.filter(&input.read(cx).value());
                cx.notify()
            }
        })
        .detach();

        let plan = cx.new(|cx| {
            EditorState::new(w, cx).default_value(
                serde_json::to_string_pretty(
                    &movie
                        .audit
                        .and_then(|a| a.get("replay"))
                        .cloned()
                        .unwrap_or_else(|| preset(movie.scene)),
                )
                .unwrap(),
            )
        });
        // A full channel already represents a pending redraw. The mailbox holds
        // only the newest complete frame, even while the window is busy.
        let (wake, updates) = async_channel::bounded(1);
        let external_pack = trovepal_core::sim_pack::load_installed().ok().flatten();
        let mod_cfg_entries = movie
            .tmod_base
            .as_deref()
            .and_then(|base| trovepal_core::sim_pack::load_tmod_cfg_for_swf(base, &movie.file_name))
            .map(|(entries, _)| entries)
            .unwrap_or_default();
        let sim_pack_url = cx.new(|cx| {
            InputState::new(w, cx)
                .default_value(trovepal_core::sim_pack::load_sim_pack_url())
                .placeholder(t("swf.live.simPackUrlHint"))
        });
        let sim_pack_anon = cx.new(|cx| {
            InputState::new(w, cx).placeholder(t("swf.live.simPackAnonHint"))
        });
        let mut view = Self {
            wake,
            movie,
            dir,
            shared_world,
            shared_events,
            console: false,
            chinese: trovepal_core::i18n::current().starts_with("zh"),
            textures: false,
            simulate_enabled: true,
            auto_attempted: false,
            auto_failed: false,
            ready_session: 0,
            debug_open: false,
            log_open: true,
            status_is_ready: false,
            external_pack,
            mod_cfg_entries,
            active_host_rules: Vec::new(),
            sim_pack_url,
            sim_pack_anon,
            sim_pack_busy: false,
            open_started: Instant::now(),
            first_frame_ms: None,
            init_done_ms: None,
            link: None,
            ready: false,
            full: false,
            adapter_error: None,
            paused: false,
            hidden: false,
            session: 0,
            number: 0,
            frame: None,
            bounds: Default::default(),
            focus,
            active: true,
            native_size: false,
            tab: 0,
            quick,
            pack,
            pack_path,
            enabled_pack: true,
            imported: false,
            browsing: true,
            directory: Default::default(),
            flow: None,
            awaiting_execute: None,
            all_events: false,
            invalid_field: None,
            catalog: vec![],
            chat_has_tab: false,
            chat_active: false,
            name,
            selected: String::new(),
            fields: vec![],
            projection: cx.new(|cx| InputState::new(w, cx).placeholder(label("keyHint"))),
            host: Default::default(),
            plan,
            rules_editor: None,
            rules_list: false,
            world_inputs: None,
            records: VecDeque::new(),
            lost: 0,
            status: String::new(),
            error: false,
            request: 0,
            pending: None,
            replay: None,
            started: Instant::now(),
        };
        view.start(w);
        cx.spawn_in(w, async move |weak, cx| {
            while updates.recv().await.is_ok() {
                if weak.update_in(cx, |v, w, cx| v.poll(w, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Check focus, visibility and timeouts even when playback is paused.
        cx.spawn_in(w, async move |weak, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            if weak.update_in(cx, |v, w, cx| v.poll(w, cx)).is_err() {
                break;
            }
        })
        .detach();
        view
    }
    fn sim_env_tab(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> AnyElement {
        let pack_status = if let Some(pack) = &self.external_pack {
            tf("swf.live.simPackLoaded", &[pack.scenes.len().to_string()])
        } else {
            t("swf.live.simPackEmpty")
        };
        let mod_cfg_badge = self
            .movie
            .tmod_base
            .as_ref()
            .filter(|_| !self.mod_cfg_entries.is_empty())
            .map(|base| {
                tf(
                    "swf.live.simPackModCfg",
                    &[base.clone(), self.mod_cfg_entries.len().to_string()],
                )
            });
        let has_pack = self.external_pack.is_some();
        let pack_busy = busy || self.sim_pack_busy;
        v_flex()
            .id("sim-env-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_4()
            .pr_1()
            // Section 1: External simulation pack
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .pb_3()
                    .border_b_1()
                    .border_color(p.line)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(p.ink)
                                    .child(t("swf.live.sectionSimPack")),
                            )
                            .when_some(mod_cfg_badge, |el, badge| {
                                el.child(
                                    div()
                                        .px_2()
                                        .py(px(1.))
                                        .rounded(p.radius_sm())
                                        .bg(p.accent_soft)
                                        .text_size(px(11.))
                                        .text_color(p.accent_text)
                                        .child(badge),
                                )
                            }),
                    )
                    .child(div().text_size(px(11.5)).text_color(p.ink3).child(pack_status))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .items_center()
                            .child(
                                button("import-sim-pack")
                                    .small()
                                    .disabled(pack_busy)
                                    .label(t("swf.live.simPackImport"))
                                    .render(p)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.import_sim_pack_dialog(w, cx);
                                    })),
                            )
                            .when(has_pack, |el| {
                                el.child(
                                    button("clear-sim-pack")
                                        .small()
                                        .quiet()
                                        .disabled(pack_busy)
                                        .label(t("swf.live.simPackClear"))
                                        .render(p)
                                        .on_click(cx.listener(|v, _, w, cx| {
                                            match trovepal_core::sim_pack::remove_installed() {
                                                Ok(()) => {
                                                    v.external_pack = None;
                                                    v.reload_with(ReloadMode::Current, w, cx);
                                                    v.status = t("swf.live.simPackCleared");
                                                }
                                                Err(e) => v.fail(e),
                                            }
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.sim_pack_url).small()),
                            )
                            .child(
                                button("download-sim-pack")
                                    .small()
                                    .disabled(pack_busy)
                                    .label(t(if self.sim_pack_busy {
                                        "swf.live.simPackDownloading"
                                    } else {
                                        "swf.live.simPackDownload"
                                    }))
                                    .render(p)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.download_sim_pack(w, cx);
                                    })),
                            ),
                    ),
            )
            // Section 2: Recorder & anonymize export
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .pb_3()
                    .border_b_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(crate::widgets::W600)
                            .text_color(p.ink)
                            .child(t("swf.live.sectionRecorder")),
                    )
                    .child(Input::new(&self.sim_pack_anon).small())
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .items_center()
                            .child(
                                button("build-recorder-mod")
                                    .small()
                                    .disabled(pack_busy)
                                    .label(t(if self.sim_pack_busy {
                                        "swf.live.genRecorderBusy"
                                    } else {
                                        "swf.live.genRecorderMod"
                                    }))
                                    .render(p)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.build_recorder_dialog(w, cx);
                                    })),
                            )
                            .when(has_pack, |el| {
                                el.child(
                                    button("export-sim-pack")
                                        .small()
                                        .disabled(pack_busy)
                                        .label(t("swf.live.simPackExport"))
                                        .render(p)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.export_sim_pack_dialog(cx);
                                        })),
                                )
                            }),
                    ),
            )
            // Section 3: Runtime environment switches
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(crate::widgets::W600)
                            .text_color(p.ink)
                            .child(t("swf.live.sectionRuntime")),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .flex_wrap()
                            .items_center()
                            .when(self.movie.scene == "gems", |el| {
                                el.child(
                                    button("console")
                                        .small()
                                        .disabled(busy)
                                        .label(if self.console { "Windows" } else { "PS4" })
                                        .render(p)
                                        .on_click(cx.listener(|v, _, w, cx| {
                                            v.console = !v.console;
                                            v.plan = cx.new(|cx| {
                                                EditorState::new(w, cx).default_value(
                                                    serde_json::to_string_pretty(&preset(
                                                        if v.console { "console" } else { "gems" },
                                                    ))
                                                    .unwrap(),
                                                )
                                            });
                                            v.start(w);
                                            cx.notify()
                                        })),
                                )
                            })
                            .child(
                                button("preview-language")
                                    .small()
                                    .disabled(busy)
                                    .label(if self.chinese { "EN" } else { "中文" })
                                    .render(p)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.chinese = !v.chinese;
                                        v.start(w);
                                        cx.notify()
                                    })),
                            )
                            .child(crate::widgets::with_tip(
                                button("texture-override")
                                    .small()
                                    .disabled(busy)
                                    .label(t(if self.textures {
                                        "swf.live.original"
                                    } else {
                                        "swf.live.replace"
                                    }))
                                    .render(p)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.textures = !v.textures;
                                        v.start(w);
                                        cx.notify()
                                    })),
                                format!(
                                    "{}  {}",
                                    t("swf.live.textureHint"),
                                    transport::output().join("textures").display()
                                ),
                            ))
                            .child({
                                let mode = button("full-values")
                                    .small()
                                    .disabled(busy)
                                    .label(label(if self.full { "fullOn" } else { "fullOff" }))
                                    .tip(label("fullHelp"));
                                (if self.full { mode.primary() } else { mode })
                                    .render(p)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        if v.busy() {
                                            return;
                                        }
                                        v.full = !v.full;
                                        v.reload_with(ReloadMode::Current, w, cx);
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
            .into_any_element()
    }
    fn world_summary(&self) -> String {
        let state = self.shared_world.lock().unwrap();
        let extra = self.shared_events.lock().unwrap().len();
        let mut text = format_world_summary(&state);
        if extra > 0 {
            text.push_str(&tf("swf.live.worldRulesCount", &[extra.to_string()]));
        }
        text
    }
    fn rule_rows(
        &self,
        editor: &Entity<EditorState>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows = v_flex().id("scene-rule-rows").h_full().overflow_y_scroll().gap_1();
        match parse_rules_json(&editor.read(cx).value()) {
            Err(e) => rows = rows.child(e),
            Ok(rules) if rules.is_empty() => rows = rows.child(t("swf.live.worldEmpty")),
            Ok(rules) => {
                for (index, rule) in rules.iter().enumerate() {
                    let scene = rule["scene"].as_str().unwrap_or_default();
                    let event = rule["event"].as_str().unwrap_or_default();
                    let mut targets = rule["calls"].as_array().into_iter().flatten()
                        .filter_map(|call| call["name"].as_str()).collect::<Vec<_>>();
                    for key in ["stateUpdate", "returnValue"] {
                        if rule.get(key).is_some() {
                            targets.push(key);
                        }
                    }
                    let title = format!("{scene} · {event}");
                    let detail = targets.join(", ");
                    rows = rows.child(
                        h_flex().flex_none().items_center().gap_2()
                            .child(v_flex().flex_1().min_w_0()
                                .child(div().truncate().child(title))
                                .child(div().truncate().text_color(p.ink3).child(detail)))
                            .child(
                                button(("remove-draft-rule", index))
                                    .small()
                                    .label(t("swf.live.worldRemove"))
                                    .render(p)
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        let Some(editor) = &v.rules_editor else { return };
                                        let raw = editor.read(cx).value();
                                        if let Ok(mut draft) = parse_rules_json(&raw) {
                                            if index < draft.len() {
                                                draft.remove(index);
                                                let text = serde_json::to_string_pretty(&draft).unwrap();
                                                v.rules_editor = Some(cx.new(|cx| {
                                                    EditorState::new(w, cx).default_value(text)
                                                }));
                                                v.status = t("swf.live.worldRemoved");
                                                v.error = false;
                                                cx.notify();
                                            }
                                        }
                                    })),
                            ),
                    );
                }
            }
        }
        rows.into_any_element()
    }

    fn toggle_world_inputs(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.world_inputs.take().is_none() {
            let state = self.shared_world.lock().unwrap();
            let flux = world_summary_counts(&state).0;
            let progress = state["questProgress"].as_u64().unwrap_or(0);
            self.world_inputs = Some([flux, progress].map(|n| {
                cx.new(|cx| InputState::new(w, cx).default_value(n.to_string()))
            }));
        }
        cx.notify();
    }

    fn apply_world_inputs(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some([balance, progress]) = &self.world_inputs else {
            return;
        };
        let balance = balance.read(cx).value();
        let progress = progress.read(cx).value();
        let result = edit_world(&mut self.shared_world.lock().unwrap(), &balance, &progress);
        match result {
            Ok(()) => {
                self.world_inputs = None;
                self.error = false;
                self.reload_with(ReloadMode::Current, w, cx);
            }
            Err(key) => self.fail(t(key)),
        }
        cx.notify();
    }

    fn export_world_dialog(&mut self, cx: &mut Context<Self>) {
        let start = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let save = cx.prompt_for_new_path(&start, Some("trovepal-world.json"));
        let payload = export_world_pack(
            &self.shared_world.lock().unwrap(),
            &self.shared_events.lock().unwrap(),
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = save.await else {
                return;
            };
            let res = serde_json::to_string_pretty(&payload)
                .map_err(|e| e.to_string())
                .and_then(|s| fs::write(&path, s).map_err(|e| e.to_string()));
            this.update(cx, |v, cx| {
                match res {
                    Ok(()) => {
                        v.error = false;
                        v.status = path.display().to_string();
                    }
                    Err(e) => v.fail(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    fn import_world_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let open = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("swf.live.worldImport").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let Ok(Ok(Some(paths))) = open.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let res = fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|raw| parse_world_pack(&raw));
            this.update_in(cx, |v, w, cx| {
                match res {
                    Ok((world, events)) => {
                        *v.shared_world.lock().unwrap() = world;
                        *v.shared_events.lock().unwrap() = events;
                        v.world_inputs = None;
                        v.rules_editor = None;
                        v.reload_with(ReloadMode::Current, w, cx);
                    }
                    Err(e) => v.fail(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    fn release(&mut self, w: &mut Window) {
        if let Some(old) = self.frame.take() {
            let _ = w.drop_image(old);
        }
    }
    fn auto_init_plan(&self) -> compatibility::AutoInitPlan {
        compatibility::resolve_auto_init_full(
            self.movie.audit,
            &self.movie.swf_stem,
            self.simulate_enabled,
            compatibility::auto_init_table(),
            self.external_pack.as_ref(),
            &self.catalog,
            &self.mod_cfg_entries,
        )
    }
    fn merged_rules(&self) -> Vec<J> {
        let mut rules = self.host.applied.clone();
        for row in &self.active_host_rules {
            if iggy_preview::host_rules::valid(row)
                && !rules.contains(row)
                && iggy_preview::host_rules::valid_list(
                    &[rules.as_slice(), std::slice::from_ref(row)].concat(),
                )
            {
                rules.push(row.clone());
            }
        }
        rules
    }
    fn anon_names(&self, cx: &App) -> Vec<String> {
        self.sim_pack_anon
            .read(cx)
            .value()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }
    fn build_recorder_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.sim_pack_busy {
            return;
        }
        let Some(game_dir) = self.dir.clone() else {
            self.fail(t("swf.live.genRecorderNoGame"));
            cx.notify();
            return;
        };
        let start = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let save = cx.prompt_for_new_path(&start, Some("TrovePalParamRecorder.tmod"));
        cx.spawn_in(w, async move |this, cx| {
            let Ok(Ok(Some(out_path))) = save.await else {
                return;
            };
            this.update(cx, |v, cx| {
                v.sim_pack_busy = true;
                v.error = false;
                v.status_is_ready = false;
                v.status = t("swf.live.genRecorderBusy");
                cx.notify();
            })
            .ok();
            let res = cx
                .background_executor()
                .spawn(async move {
                    super::recorder_build::build_recorder_tmod(
                        &game_dir,
                        &out_path,
                        None,
                        "TrovePalParamRecorder",
                        "TrovePalTools",
                        false,
                    )
                })
                .await;
            this.update(cx, |v, cx| {
                v.sim_pack_busy = false;
                match res {
                    Ok(summary) => {
                        v.error = false;
                        v.status = tf(
                            "swf.live.genRecorderDone",
                            &[summary.instrumented.to_string(), summary.skipped.to_string()],
                        );
                    }
                    Err(e) => v.fail(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    fn export_sim_pack_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(mut pack) = self.external_pack.clone() else {
            return;
        };
        let anon = self.anon_names(cx);
        trovepal_core::sim_pack::anonymize_sim_pack(&mut pack, &anon);
        let start = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let save = cx.prompt_for_new_path(&start, Some("swf-sim-pack.json"));
        let count = pack.scenes.len();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(out_path))) = save.await else {
                return;
            };
            let res = serde_json::to_vec_pretty(&pack)
                .map_err(|e| e.to_string())
                .and_then(|bytes| super::recorder_build::write_atomic(&out_path, &bytes));
            this.update(cx, |v, cx| {
                match res {
                    Ok(()) => {
                        v.error = false;
                        v.status_is_ready = false;
                        v.status = tf("swf.live.simPackExported", &[count.to_string()]);
                    }
                    Err(e) => v.fail(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    fn import_sim_pack_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let anon = self.anon_names(cx);
        let open = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("swf.live.simPackImport").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let Ok(Ok(Some(paths))) = open.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let res = cx
                .background_executor()
                .spawn(async move {
                    let is_cfg = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("cfg"));
                    if is_cfg {
                        let incoming = trovepal_core::sim_pack::parse_recorder_cfg(&path, &anon)?;
                        let base = trovepal_core::sim_pack::load_installed().ok().flatten();
                        let merged = trovepal_core::sim_pack::merge_sim_packs(base, incoming);
                        let raw = serde_json::to_string_pretty(&merged).map_err(|e| e.to_string())?;
                        trovepal_core::sim_pack::install_from_str(&raw)
                    } else {
                        trovepal_core::sim_pack::install_from_file(&path)
                    }
                })
                .await;
            this.update_in(cx, |v, w, cx| {
                match res {
                    Ok(pack) => {
                        let count = pack.scenes.len();
                        v.external_pack = Some(pack);
                        v.reload_with(ReloadMode::Current, w, cx);
                        v.status = tf("swf.live.simPackImported", &[count.to_string()]);
                    }
                    Err(e) => v.fail(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    fn download_sim_pack(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.sim_pack_busy {
            return;
        }
        let url = self.sim_pack_url.read(cx).value().trim().to_owned();
        if let Err(e) = trovepal_core::sim_pack::save_sim_pack_url(&url) {
            self.fail(e);
            cx.notify();
            return;
        }
        if url.is_empty() {
            self.fail(t("swf.live.simPackUrlHint"));
            cx.notify();
            return;
        }
        self.sim_pack_busy = true;
        self.status_is_ready = false;
        self.status = t("swf.live.simPackDownloading");
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::sim_pack::download_and_install(&url) })
                .await;
            this.update_in(cx, |v, w, cx| {
                v.sim_pack_busy = false;
                match res {
                    Ok(pack) => {
                        let count = pack.scenes.len();
                        v.external_pack = Some(pack);
                        v.reload_with(ReloadMode::Current, w, cx);
                        v.status = tf("swf.live.simPackImported", &[count.to_string()]);
                    }
                    Err(e) => v.fail(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    fn ready_status(&self) -> String {
        let mode = label(self.auto_init_plan().mode_label_key());
        format!("{} · {mode}", t("swf.live.ready"))
    }
    fn start(&mut self, w: &mut Window) {
        self.link.take();
        self.flow = None;
        self.awaiting_execute = None;
        self.full = false;
        self.adapter_error = None;
        self.auto_attempted = false;
        self.auto_failed = false;
        self.ready_session = 0;
        self.open_started = Instant::now();
        self.first_frame_ms = None;
        self.init_done_ms = None;
        self.release(w);
        self.session = 0;
        self.number = 0;
        self.hidden = false;
        self.paused = false;
        self.ready = false;
        self.error = false;
        self.pending = None;
        self.replay = None;
        self.records.clear();
        self.lost = 0;
        self.status_is_ready = false;
        self.status = t("swf.live.loadingResources");
        self.started = Instant::now();
        self.link = Some(Connection::start(
            self.movie.clone(),
            self.dir.clone(),
            self.console,
            self.chinese,
            self.textures,
            self.wake.clone(),
        ));
    }
    fn send(&self, mut v: J) {
        if v["op"] == "input" && (!self.ready || self.replay.is_some()) {
            return;
        }
        v["session"] = json!(self.session);
        if let Some(link) = &self.link {
            let _ = link.commands.try_send(v);
        }
    }
    fn fail(&mut self, msg: String) {
        self.flow = None;
        self.awaiting_execute = None;
        self.error = true;
        self.status_is_ready = false;
        self.pending = None;
        self.status = if let Some(replay) = self.replay.take() {
            let (auto_failed, is_ready, op, status) =
                replay_failure_outcome(replay.origin, replay.index, &msg);
            self.auto_failed = self.auto_failed || auto_failed;
            self.status_is_ready = is_ready;
            self.send(json!({"op": op}));
            status
        } else {
            msg
        };
    }
    fn preset_example(&self, name: &str) -> Option<J> {
        let args = self.definition(name)?.example.as_ref()?;
        let params = self.catalog.iter().find(|v| v["name"] == name)?["params"].as_array()?;
        presets::accepts(params, args.len()).then(|| J::Array(args.clone()))
    }
    fn select(&mut self, name: String, w: &mut Window, cx: &mut Context<Self>) {
        self.selected = name.clone();
        self.projection.update(cx, |s, cx| s.set_value("", w, cx));
        self.invalid_field = None;
        self.browsing = false;
        let sample = self.preset_example(&name);
        let fallback = vec![json!({"name":"args","type":"JSON"})];
        let params = self
            .catalog
            .iter()
            .find(|v| v["name"] == name)
            .and_then(|f| f["params"].as_array())
            .unwrap_or(&fallback);
        self.fields = params
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let ty = f["type"].as_str().unwrap_or_default().to_string();
                let default = f.get("default").cloned();
                let initial = if ty == "JSON" {
                    "[]".into()
                } else if complex(&ty) {
                    default.as_ref().map(json_text).unwrap_or_default()
                } else {
                    default
                        .as_ref()
                        .map(|v| {
                            v.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| v.to_string())
                        })
                        .unwrap_or_default()
                };
                let hint = sample
                    .as_ref()
                    .and_then(|s| s.get(i))
                    .map(|value| {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string())
                    })
                    .unwrap_or_else(|| actions::kind(&ty));
                let value = cx.new(|cx| {
                    InputState::new(w, cx)
                        .default_value(initial)
                        .placeholder(hint)
                });
                cx.subscribe(&value, move |v, _, event, cx| match event {
                    InputEvent::PressEnter {
                        secondary: false, ..
                    } => v.submit(cx),
                    InputEvent::Change if v.invalid_field == Some(i) => {
                        v.invalid_field = None;
                        cx.notify()
                    }
                    _ => {}
                })
                .detach();
                Field {
                    label: f["name"].as_str().unwrap_or_default().into(),
                    ty,
                    boolean: f["default"] == true,
                    value,
                    enabled: default.is_none(),
                    default,
                }
            })
            .collect();
        cx.notify();
    }
    fn arguments(&self, cx: &App) -> Result<Vec<J>, usize> {
        let mut args = vec![];
        for (i, f) in self.fields.iter().enumerate() {
            if !f.enabled {
                continue;
            }
            if i != args.len() {
                return Err(i);
            }
            let value = f.value.read(cx).value();
            let v = match f.ty.as_str() {
                "String" => json!(value.to_string()),
                "Boolean" => json!(f.boolean),
                "uint" => json!(value.parse::<u32>().map_err(|_| i)?),
                "int" => json!(value.parse::<i32>().map_err(|_| i)?),
                "Number" => {
                    let n = value.parse::<f64>().map_err(|_| i)?;
                    if !n.is_finite() || value.parse::<i128>().is_ok_and(|v| v != n as i128) {
                        return Err(i);
                    }
                    json!(n)
                }
                ty if complex(ty) => parse_complex(ty, &value).ok_or(i)?,
                "JSON" => {
                    let list: Vec<J> = serde_json::from_str(&value).map_err(|_| i)?;
                    return (list.len() <= 32 && list.iter().all(valid_value))
                        .then_some(list)
                        .ok_or(i);
                }
                _ => return Err(i),
            };
            args.push(v)
        }
        Ok(args)
    }

    fn call_with_fields(&mut self, name: &str, args: J, fields: J) {
        self.error = false;
        self.status_is_ready = false;
        self.status = label("running");
        self.request += 1;
        self.pending = Some(self.request);
        self.started = Instant::now();
        self.send(
            json!({"op":"invoke","name":name,"args":args,"fields":fields,"request":self.request}),
        );
    }
    fn reload_with(&mut self, mode: ReloadMode, w: &mut Window, cx: &App) {
        self.auto_failed = false;
        let simulate = match mode {
            ReloadMode::Current => {
                let plan = self.auto_init_plan();
                self.active_host_rules = plan.host_rules().to_vec();
                let steps: VecDeque<J> = plan.steps().iter().cloned().collect();
                if steps.is_empty() {
                    self.replay = None;
                } else {
                    match build_replay(steps, Vec::new(), ReplayOrigin::Auto) {
                        Ok(replay) => self.replay = Some(replay),
                        Err(e) => {
                            self.auto_failed = true;
                            self.replay = None;
                            return self.fail(e);
                        }
                    }
                }
                plan.uses_simulation()
            }
            ReloadMode::Native => {
                self.active_host_rules.clear();
                self.replay = None;
                false
            }
            ReloadMode::ManualReplay => {
                self.active_host_rules.clear();
                let Ok(steps) = serde_json::from_str::<VecDeque<J>>(&self.plan.read(cx).value())
                else {
                    return self.fail(t("swf.live.invalid"));
                };
                // Only the unedited, hash-matched example may repeat recorded warnings.
                let baseline = self
                    .movie
                    .audit
                    .filter(|a| !self.full && a["replay"] == json!(&steps))
                    .and_then(|a| a["diagnostics"].as_array())
                    .cloned()
                    .unwrap_or_default();
                match build_replay(steps, baseline, ReplayOrigin::Manual) {
                    Ok(replay) => self.replay = Some(replay),
                    Err(e) => return self.fail(e),
                }
                self.simulated_scene()
            }
        };
        self.ready = false;
        self.ready_session = 0;
        self.first_frame_ms = None;
        self.init_done_ms = None;
        self.open_started = Instant::now();
        self.started = Instant::now();
        self.pending = None;
        self.status_is_ready = false;
        self.status = if self.replay.is_some() {
            t("swf.live.initializing")
        } else {
            t("swf.live.loadingResources")
        };
        self.release(w);
        let world = self.shared_world.lock().unwrap().clone();
        let events = self.shared_events.lock().unwrap().clone();
        self.send(json!({
            "op":"reload",
            "rules":self.merged_rules(),
            "full":self.full,
            "simulate":simulate,
            "scene":self.movie.rule_scene,
            "sceneEvents":events,
            "world":world
        }));
    }
    fn next(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(replay) = &mut self.replay else {
            return;
        };
        let Some(step) = replay.steps.pop_front() else {
            let diagnostics = replay.diagnostics;
            let origin = replay.origin;
            self.replay = None;
            self.send(json!({"op":"resume"}));
            if origin == ReplayOrigin::Auto {
                if self.init_done_ms.is_none() {
                    let ms = self.open_started.elapsed().as_millis() as u64;
                    self.init_done_ms = Some(ms);
                    record_perf_time(self.movie.display_scene(), self.session, "init_done_ms", ms);
                }
                self.status_is_ready = diagnostics == 0;
                self.status = if diagnostics == 0 {
                    self.ready_status()
                } else {
                    format!("{} · {diagnostics}", label("auditReplayWarnings"))
                };
                if !self.debug_open && w.is_window_active() {
                    self.focus.focus(w, cx);
                }
            } else {
                self.status_is_ready = false;
                self.status = if diagnostics == 0 {
                    t("swf.live.passed")
                } else {
                    format!("{} · {diagnostics}", label("auditReplayWarnings"))
                };
            }
            return;
        };
        replay.index += 1;
        if replay.origin == ReplayOrigin::Auto {
            self.status_is_ready = false;
            self.status = tf(
                "swf.live.initializingStep",
                &[replay.index.to_string(), replay.total.to_string()],
            );
        }
        self.started = Instant::now();
        if let Some(name) = step["invoke"].as_str() {
            replay.expected = step.get("expect").cloned();
            let fields = step
                .get("fields")
                .or_else(|| if self.full { None } else { step.get("expect") })
                .cloned()
                .unwrap_or_default();
            self.call_with_fields(name, step.get("args").cloned().unwrap_or(json!([])), fields);
        } else if let Some(n) = step["advanceFrames"].as_u64() {
            replay.wait = n as usize;
            self.send(json!({"op":"step"}))
        } else {
            self.send(json!({"op":"capture"}))
        }
    }
    fn event(&mut self, v: J, w: &mut Window, cx: &mut Context<Self>) {
        match v["event"].as_str().unwrap_or("") {
            "catalog" => {
                self.catalog = v["functions"].as_array().cloned().unwrap_or_default();
                self.refresh_directory(cx);
                self.selected.clear();
                self.fields.clear();
                self.browsing = true;
                let mut want_sim = false;
                if !self.auto_attempted {
                    self.auto_attempted = true;
                    let plan = self.auto_init_plan();
                    self.active_host_rules = plan.host_rules().to_vec();
                    want_sim = plan.uses_simulation();
                    let steps: VecDeque<J> = plan.steps().iter().cloned().collect();
                    if !steps.is_empty() {
                        match build_replay(steps, Vec::new(), ReplayOrigin::Auto) {
                            Ok(replay) => {
                                self.replay = Some(replay);
                                self.status = t("swf.live.initializing");
                            }
                            Err(_) => {
                                want_sim = false;
                                self.auto_failed = true;
                                self.replay = None;
                            }
                        }
                    }
                }
                let world = self.shared_world.lock().unwrap().clone();
                let events = self.shared_events.lock().unwrap().clone();
                self.send(json!({
                    "op":"configure",
                    "rules":self.merged_rules(),
                    "full":self.full,
                    "simulate":want_sim,
                    "localChat":self.movie.scene=="chat",
                    "scene":self.movie.rule_scene,
                    "sceneEvents":events,
                    "world":world
                }));
            }
            "world" => {
                if let Some(state) = v.get("state") {
                    *self.shared_world.lock().unwrap() = state.clone();
                }
            }
            "start" => {
                self.host.state = iggy_preview::host_rules::INITIAL.into();
                self.full = v["full"] == true;
                self.adapter_error = v["adapterError"].as_str().map(str::to_owned);
                if self.catalog.iter().any(|f| f["observed"] == true) {
                    self.catalog.retain(|f| f["observed"] != true);
                    self.refresh_directory(cx);
                }
                self.session = v["session"].as_u64().unwrap_or_default();
                self.number = 0;
                self.flow = None;
                self.awaiting_execute = None;
                self.chat_has_tab = false;
                self.chat_active = false;
                self.release(w);
            }
            "ready" => {
                if is_duplicate_ready(self.ready, self.ready_session, self.session) {
                    return;
                }
                self.ready = true;
                self.ready_session = self.session;
                self.error = false;
                if let Some(e) = self.adapter_error.take() {
                    self.fail(format!("{} · {e}", label("adapterFallback")));
                    return;
                }
                if self.replay.is_some() {
                    self.status_is_ready = false;
                    self.status = t("swf.live.initializing");
                    self.send(json!({"op":"pause"}));
                } else {
                    if self.init_done_ms.is_none() {
                        let ms = self.open_started.elapsed().as_millis() as u64;
                        self.init_done_ms = Some(ms);
                        record_perf_time(
                            self.movie.display_scene(),
                            self.session,
                            "init_done_ms",
                            ms,
                        );
                    }
                    self.status_is_ready = true;
                    self.status = self.ready_status();
                    if !self.debug_open && w.is_window_active() {
                        self.focus.focus(w, cx);
                    }
                }
            }
            "trace" => {
                if v["session"] == self.session && v["dir"] == "SWF → Rust" {
                    if let Some(after) = v["after"].as_str() {
                        self.host.state = after.into()
                    }
                }
                if directory::remember(&mut self.catalog, &v, self.session) {
                    self.refresh_directory(cx);
                }
                if v["session"] == self.session && v["dir"] == "Rust → SWF" && v["error"].is_null()
                {
                    match v["name"].as_str() {
                        Some("addTab") => self.chat_has_tab = true,
                        Some("onSetActive") => self.chat_active = v["args"][0] == true,
                        _ => {}
                    }
                }
                if self.records.len() == 1000 {
                    self.records.pop_front();
                    self.lost += 1;
                }
                if v["error"].is_string() && self.replay.is_some() {
                    let known = self
                        .replay
                        .as_mut()
                        .is_some_and(|r| r.accept_diagnostic(&v));
                    if !known {
                        self.fail(show(&v));
                    }
                }
                if v["dir"] == "SWF → Rust"
                    && self.awaiting_execute.as_ref().map_or_else(
                        || self.movie.scene == "chat" && v["name"] == "OnExecute",
                        |(cb, text, _)| v["name"] == *cb && v["args"][0] == *text,
                    )
                    && v["session"] == self.session
                    && self.replay.is_none()
                {
                    self.awaiting_execute = None;
                    self.error = v["error"].is_string();
                    self.status = if v["name"] != "OnExecute" {
                        format!("{} · {}", v["name"], show(&v))
                    } else if v["source"] == "自定义" {
                        label("customResponse")
                    } else if !self.error && v["result"] == true {
                        format!(
                            "{} · {}",
                            label("sent"),
                            v["args"][0].as_str().unwrap_or_default()
                        )
                    } else {
                        label("notSent")
                    };
                }
                self.records.push_back(v);
            }
            "reply" if self.pending.is_some() && self.pending == v["request"].as_u64() => {
                self.pending = None;
                let result = format!(
                    "{} → {}  ·  {} μs",
                    v["name"].as_str().unwrap_or(""),
                    show(&v),
                    v["us"]
                );
                if v["error"].is_string()
                    || self
                        .replay
                        .as_ref()
                        .and_then(|r| r.expected.as_ref())
                        .is_some_and(|e| !same(e, &v["result"]))
                {
                    self.fail(result)
                } else {
                    if let Some(flow) = self.flow.take() {
                        self.advance_flow(flow, &v, w, cx);
                        return;
                    }
                    self.error = false;
                    self.status_is_ready = false;
                    self.status = result;
                    self.next(w, cx);
                }
            }
            "control" => {
                let action = v["action"].as_u64().unwrap_or_default();
                if matches!(action, 2 | 6 | 7) {
                    self.paused = action != 7;
                }
                if self.replay.is_some() {
                    if action == 2 {
                        if let Some(r) = &mut self.replay {
                            r.wait = r.wait.saturating_sub(1);
                            if r.wait > 0 {
                                self.send(json!({"op":"step"}));
                                return;
                            }
                        }
                    }
                    if matches!(action, 2 | 4 | 6) {
                        self.next(w, cx);
                    }
                } else if action == 4 && !self.error {
                    self.status = transport::output()
                        .join(v["detail"].as_str().unwrap_or(""))
                        .display()
                        .to_string();
                }
            }
            "error" | "exit" => {
                self.link.take();
                self.ready = false;
                self.fail(format!("{} · {}", t("swf.live.exited"), v["error"]));
            }
            _ => {}
        }
    }
    fn poll(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.link.is_none() {
            return;
        }
        let mut changed = false;
        for _ in 0..512 {
            let Some(event) = self.link.as_ref().and_then(|l| l.messages.try_recv().ok()) else {
                break;
            };
            self.event(event, w, cx);
            changed = true;
        }
        if let Some(link) = &self.link {
            let frame = link.frame.lock().unwrap().take();
            if let Some(f) = frame.filter(|f| self.ready && f.session == self.session) {
                if self.first_frame_ms.is_none() {
                    let ms = self.open_started.elapsed().as_millis() as u64;
                    self.first_frame_ms = Some(ms);
                    record_perf_time(self.movie.display_scene(), self.session, "first_frame_ms", ms);
                }
                self.release(w);
                self.frame = Some(Arc::new(RenderImage::new(vec![image::Frame::new(f.data)])));
                self.number = f.number;
                changed = true;
            }
            if self.active != w.is_window_active() {
                self.active = !self.active;
                if !self.active {
                    self.send(json!({"op":"input","kind":"blur"}));
                }
            }
            if self.ready && self.hidden == w.is_visible() {
                self.hidden = !self.hidden;
                self.send(json!({"op":if self.hidden{"hide"}else{"show"}}));
            }
            if (!self.ready || self.pending.is_some() || self.replay.is_some())
                && self.started.elapsed() > Duration::from_secs(15)
            {
                self.link.take();
                self.ready = false;
                self.fail(t("swf.live.exited"));
                changed = true;
            }
        }
        if self
            .awaiting_execute
            .as_ref()
            .is_some_and(|(_, _, since)| since.elapsed() >= Duration::from_secs(5))
        {
            self.awaiting_execute = None;
            self.error = true;
            self.status = label("unconfirmed");
            changed = true;
        }
        if changed {
            cx.notify()
        }
    }
}
fn valid_step(step: &J) -> bool {
    let Some(map) = step.as_object() else {
        return false;
    };
    if map.contains_key("invoke") {
        return step["invoke"].is_string()
            && map
                .keys()
                .all(|k| matches!(k.as_str(), "invoke" | "args" | "expect" | "fields"))
            && map.get("args").is_none_or(|a| {
                a.as_array()
                    .is_some_and(|args| args.iter().all(valid_value))
            })
            && map.get("expect").is_none_or(valid_value)
            && map.get("fields").is_none_or(valid_value);
    }
    map.len() == 1
        && (step["capture"].is_string() || matches!(step["advanceFrames"].as_u64(), Some(1..=300)))
}

impl Inspector {
    fn pointer(&self, kind: &str, pos: Point<Pixels>, code: i32) {
        let b = self.bounds.get();
        if !self.ready || self.replay.is_some() {
            return;
        }
        let (width, height) = self.movie.size;
        let (x, y) = if b.contains(&pos) && b.size.width > px(0.) && b.size.height > px(0.) {
            (
                ((pos.x - b.origin.x) / b.size.width * width as f32) as i32,
                ((pos.y - b.origin.y) / b.size.height * height as f32) as i32,
            )
        } else {
            (-1, -1)
        };
        if x < 0 && matches!(kind, "down" | "wheel") {
            return;
        }
        self.send(json!({"op":"input","kind":kind,"code":code,"x":x,"y":y}));
    }
    fn keyboard(&self, key: &Keystroke, down: bool) {
        if !self.ready || self.replay.is_some() {
            return;
        }
        if let Some(code) = stage_key_code(&key.key) {
            self.send(json!({"op":"input","kind":if down{"keyDown"}else{"keyUp"},"code":code}));
        }
        if down {
            if let Some(c) = &key.key_char {
                self.send(json!({"op":"input","kind":"text","text":c}));
            }
        }
    }
    fn stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.bounds.clone();
        let fit = if self.native_size {
            ObjectFit::None
        } else {
            ObjectFit::Contain
        };
        let (width, height) = self.movie.size;
        let mut stage = div()
            .id("live-stage")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(black())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| {
                v.keyboard(&e.keystroke, true);
                cx.stop_propagation();
            }))
            .on_key_up(cx.listener(|v, e: &KeyUpEvent, _, cx| {
                v.keyboard(&e.keystroke, false);
                cx.stop_propagation();
            }))
            .on_mouse_move(
                cx.listener(|v, e: &MouseMoveEvent, _, _| v.pointer("move", e.position, 0)),
            )
            .on_hover(cx.listener(|v, over: &bool, _, _| {
                if !*over {
                    v.send(json!({"op":"input","kind":"leave"}))
                }
            }))
            .on_scroll(cx.listener(|v, e: &ScrollEvent, _, cx| {
                let dy = e.delta.pixel_delta(px(16.)).y;
                if dy != px(0.) {
                    v.pointer("wheel", e.position, if dy > px(0.) { 1 } else { -1 });
                    cx.stop_propagation();
                }
            }));
        for (button, code) in [(MouseButton::Left, 1), (MouseButton::Right, 3)] {
            stage = stage
                .on_mouse_down(
                    button,
                    cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                        v.focus.focus(w, cx);
                        if button == MouseButton::Left
                            && v.ready
                            && v.replay.is_none()
                            && v.movie.scene == "chat"
                        {
                            v.activate_chat();
                        }
                        v.pointer("down", e.position, code);
                    }),
                )
                .on_mouse_up(
                    button,
                    cx.listener(move |v, e: &MouseUpEvent, _, _| v.pointer("up", e.position, code)),
                )
                .on_mouse_up_out(
                    button,
                    cx.listener(move |v, e: &MouseUpEvent, _, _| v.pointer("up", e.position, code)),
                );
        }
        let number = self.number;
        let frame = self.frame.clone();
        let input = (self.movie.scene == "chat").then(|| (self.focus.clone(), cx.entity()));
        stage.child(
            canvas(
                move |b, _, _| {
                    let image = fit.get_bounds(b, size(width.into(), height.into()));
                    bounds.set(image);
                    image
                },
                move |b, image, w, cx| {
                    if let Some((focus, view)) = input {
                        w.handle_input(&focus, ElementInputHandler::new(image, view), cx);
                    }
                    if let Some(data) = frame {
                        if w.paint_image(b, image, Default::default(), data, 0, false)
                            .is_ok()
                        {
                            transport::trace("paint", number);
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
    fn field_name(&self, i: usize) -> String {
        let original = &self.fields[i].label;
        if self.fields[i].ty == "JSON" {
            return label("args");
        }
        if let Some(k) = self
            .definition(&self.selected)
            .and_then(|d| d.labels.get(i))
            .filter(|k| !k.is_empty())
        {
            return presets::tr(k);
        }
        if original.is_empty()
            || original
                .strip_prefix("arg")
                .is_some_and(|s| s.parse::<usize>().is_ok())
        {
            format!("{} {}", label("unknownArg"), i + 1)
        } else {
            original.clone()
        }
    }
    fn fill(&mut self, args: &J, w: &mut Window, cx: &mut Context<Self>) {
        for (i, f) in self.fields.iter_mut().enumerate() {
            let v = if f.ty == "JSON" {
                Some(args)
            } else {
                args.get(i)
            };
            f.enabled = v.is_some() || f.default.is_none();
            if let Some(v) = v {
                f.boolean = v == true;
                let text = if complex(&f.ty) {
                    json_text(v)
                } else {
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string())
                };
                f.value.update(cx, |s, cx| s.set_value(text, w, cx));
            }
        }
        self.invalid_field = None;
        cx.notify()
    }
    fn submit(&mut self, cx: &mut Context<Self>) {
        let meta = self.catalog.iter().find(|f| f["name"] == self.selected);
        if self.busy() || self.selected.is_empty() || directory::support(meta) == Support::Blocked {
            return;
        }
        match self.arguments(cx) {
            Ok(args) => {
                self.invalid_field = None;
                let Some(fields) = projection(&self.projection.read(cx).value()) else {
                    return self.fail(label("keyHint"));
                };
                self.call_with_fields(&self.selected.clone(), json!(args), fields);
            }
            Err(i) => {
                self.invalid_field = Some(i);
                self.fail(format!(
                    "{} · {} {}",
                    self.field_name(i),
                    label("formatError"),
                    actions::kind(&self.fields[i].ty)
                ));
            }
        }
        cx.notify()
    }
    fn form(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if self.browsing {
            return self.search_form(p, cx).into_any_element();
        }
        let meta = self.catalog.iter().find(|f| f["name"] == self.selected);
        let support = directory::support(meta);
        let detail = meta
            .map(|f| {
                if let Some(reason) = directory::manual_reason(f) {
                    return label(reason);
                }
                format!(
                    "{}.{} → {}   ·   ABC {} / {} +{}",
                    f["class"].as_str().unwrap_or_default(),
                    f["method"].as_str().unwrap_or_default(),
                    f["returns"].as_str().unwrap_or_default(),
                    f["tag"],
                    f["body"],
                    f["offset"]
                )
            })
            .unwrap_or_else(|| label("customHelp"));
        let def = self.definition(&self.selected);
        let title = def.map(|d| presets::tr(&d.title)).unwrap_or_default();
        let heading = if self.selected.is_empty() {
            label("chooseFunction")
        } else if title.is_empty() {
            self.selected.clone()
        } else {
            format!("{title}  ·  {}", self.selected)
        };
        let mut fields = v_flex()
            .id(SharedString::from(format!("params-{}", self.selected)))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2()
            .px_1();
        if self.imported && def.is_some() {
            fields = fields.child(div().text_color(p.warn).child(label("userPack")))
        }
        if let Some(d) = def.filter(|d| !d.description.is_empty()) {
            fields = fields.child(div().text_color(p.ink2).child(presets::tr(&d.description)))
        }
        if self.fields.is_empty() && !self.selected.is_empty() {
            fields = fields.child(div().text_color(p.ink2).child(label("zeroArgs")));
        }
        if support == Support::Manual && !self.selected.is_empty() {
            if let Some(reason) = meta.and_then(directory::manual_reason) {
                fields = fields.child(div().text_color(p.warn).child(label(reason)));
            }
            fields = fields.child(div().text_color(p.ink2).child(label("customHelp")));
        }
        if matches!(support, Support::Limited | Support::Blocked) {
            fields = fields.child(div().text_color(p.warn).child(label(
                if support == Support::Blocked {
                    "blockedArgs"
                } else {
                    "limitedArgs"
                },
            )));
        }
        if self.fields.iter().any(|f| complex(&f.ty)) {
            fields = fields.child(div().text_color(p.ink2).child(label("valueHint")));
        }
        let mut can_supply = true;
        for (i, f) in self.fields.iter().enumerate() {
            can_supply &= support == Support::Manual || (i < 32 && directory::supported(&f.ty));
            let name = self.field_name(i);
            let raw = if f.label == name || f.label.is_empty() {
                String::new()
            } else {
                format!("{} · ", f.label)
            };
            let bad = self.invalid_field == Some(i);
            let ty = actions::kind(&f.ty);
            let mut head = h_flex()
                .gap_2()
                .child(
                    div()
                        .text_color(if bad { p.bad } else { p.ink })
                        .child(name),
                )
                .child(div().text_color(p.ink3).child(format!(
                    "{}{} · {}",
                    raw,
                    ty,
                    label(if f.default.is_some() {
                        "optional"
                    } else {
                        "required"
                    })
                )));
            if !can_supply {
                fields = fields.child(
                    head.flex_wrap()
                        .flex_none()
                        .child(div().text_color(p.warn).child(label("viewOnly"))),
                );
                continue;
            }
            if let Some(d) = &f.default {
                head = head
                    .child(toggle(
                        p,
                        ("optional", i),
                        f.enabled,
                        false,
                        false,
                        move |v: &mut Self, on, cx| {
                            // Positional arguments cannot skip an earlier optional field.
                            for (j, field) in v.fields.iter_mut().enumerate() {
                                if field.default.is_some() && ((on && j <= i) || (!on && j >= i)) {
                                    field.enabled = on;
                                }
                            }
                            v.invalid_field = None;
                            cx.notify()
                        },
                        cx,
                    ))
                    .child(if f.enabled {
                        label("edit")
                    } else {
                        format!("{} {}", label("default"), json_text(d))
                    });
            }
            if f.enabled && f.ty == "Boolean" {
                head = head
                    .child(toggle(
                        p,
                        ("bool", i),
                        f.boolean,
                        false,
                        false,
                        move |v: &mut Self, on, cx| {
                            v.fields[i].boolean = on;
                            cx.notify()
                        },
                        cx,
                    ))
                    .child(label(if f.boolean { "on" } else { "off" }));
            }
            if f.enabled && complex(&f.ty) {
                for literal in ["{}", "[]", "null", "undefined"] {
                    if f.ty == "Array" && literal == "{}" {
                        continue;
                    }
                    head = head.child(
                        button((literal, i))
                            .small()
                            .label(literal)
                            .render(p)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.fields[i].value.update(cx, |s, cx| {
                                    s.set_value(literal, w, cx);
                                    s.focus(w, cx);
                                });
                                v.invalid_field = None;
                                cx.notify();
                            })),
                    );
                }
            }
            let mut row = v_flex().flex_none().gap_1().child(head.flex_wrap());
            if let Some(help) = def.and_then(|d| d.help.get(i)).filter(|s| !s.is_empty()) {
                row = row.child(div().text_color(p.ink2).child(presets::tr(help)))
            }
            if f.enabled && f.ty != "Boolean" {
                if let Some(hint) = directory::hint(&f.ty) {
                    row = row.child(div().text_color(p.ink3).child(hint));
                }
                row = row.child(Input::new(&f.value).small());
            }
            if bad {
                row = row.child(
                    div()
                        .text_color(p.bad)
                        .child(format!("{} {ty}", label("formatError"))),
                );
            }
            fields = fields.child(row)
        }
        if matches!(
            meta.and_then(|f| f["returns"].as_str()),
            None | Some("Object" | "Array" | "*" | "?")
        ) {
            fields = fields.child(
                v_flex()
                    .gap_1()
                    .flex_none()
                    .child(div().text_color(p.ink2).child(label(if self.full {
                        "autoKeys"
                    } else {
                        "returnKeys"
                    })))
                    .child(Input::new(&self.projection).small()),
            );
        }
        let sample = self.preset_example(&self.selected);
        let mut footer = h_flex().flex_none().gap_2();
        if let Some(ex) = sample {
            footer = footer.child(
                button("example")
                    .small()
                    .label(label("example"))
                    .tip(ex.to_string())
                    .render(p)
                    .on_click(cx.listener(move |v, _, w, cx| v.fill(&ex, w, cx))),
            );
        }
        footer = footer
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(p.ink3)
                    .child(
                        meta.and_then(|f| f["returns"].as_str())
                            .map(|r| format!("{}  {r}", label("reply")))
                            .unwrap_or_default(),
                    ),
            )
            .child(
                button("live-call")
                    .primary()
                    .small()
                    .label(label("submit"))
                    .disabled(
                        self.busy() || self.selected.is_empty() || support == Support::Blocked,
                    )
                    .render(p)
                    .on_click(cx.listener(|v, _, _, cx| v.submit(cx))),
            );
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .flex_none()
                    .child(crate::widgets::with_tip(
                        div()
                            .id("current-function")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(p.accent_text)
                            .child(heading),
                        detail,
                    ))
                    .child(
                        button("choose-function")
                            .small()
                            .label(format!("{} · {}", label("advanced"), self.catalog.len()))
                            .render(p)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.browsing = true;
                                v.name.update(cx, |s, cx| {
                                    s.focus(w, cx);
                                });
                                cx.notify()
                            })),
                    ),
            )
            .child(fields)
            .child(footer)
            .into_any_element()
    }

    fn log(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = v_flex()
            .id("live-log")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_1();
        let mut shown = 0;
        for v in self
            .records
            .iter()
            .rev()
            .filter(|v| {
                if self.host.only {
                    v["dir"] == "SWF → Rust"
                } else {
                    self.all_events || v["dir"] != "GDraw"
                }
            })
            .take(60)
        {
            shown += 1;
            let result = show(v);
            let text = format!(
                "{}{}#{}{}  {}  {} {} → {}   {} μs",
                if v["session"] != self.session {
                    format!("[{}] ", v["session"])
                } else {
                    String::new()
                },
                host::origin(v),
                v["id"],
                v["parent"]
                    .as_u64()
                    .map(|p| format!(" ↳{p}"))
                    .unwrap_or_default(),
                v["dir"].as_str().unwrap_or(""),
                v["name"].as_str().unwrap_or(""),
                v["args"],
                result,
                v["us"]
            );
            let name = v["name"].as_str().unwrap_or_default().to_string();
            let reuse = v["dir"] == "Rust → SWF" && v["args"].is_array();
            let args = v["args"].clone();
            let keys = v["fields"].clone();
            let seed = (v["dir"] == "SWF → Rust"
                && v["args"]
                    .as_array()
                    .is_some_and(|a| a.iter().all(valid_value))
                && valid_value(&v["result"]))
            .then(|| json!({"name":name,"args":args,"value":v["result"]}));
            let detail = if seed.is_some() {
                format!("{}\n{v}", label("hostReuse"))
            } else if reuse {
                format!("{}\n{v}", label("reuse"))
            } else {
                v.to_string()
            };
            rows = rows.child(crate::widgets::with_tip(
                div()
                    .id(("log", v["id"].as_u64().unwrap_or(0) as usize))
                    .w_full()
                    .flex_none()
                    .truncate()
                    .text_color(if v["error"].is_string() {
                        p.bad
                    } else if v["dir"] == "SWF → Rust" {
                        p.accent_text
                    } else {
                        p.ink
                    })
                    .when_some(seed, |row, seed| {
                        row.hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(move |view, _, w, cx| {
                                if !view.busy() {
                                    view.tab = 1;
                                    view.host_edit("hostAdd", Some(seed.clone()), w, cx)
                                }
                            }))
                    })
                    .when(reuse, |row| {
                        row.hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(move |view, _, w, cx| {
                                if !view.busy() {
                                    view.tab = 0;
                                    view.select(name.clone(), w, cx);
                                    view.fill(&args, w, cx);
                                    if !keys.is_null() {
                                        view.projection.update(cx, |s, cx| {
                                            s.set_value(keys.to_string(), w, cx)
                                        });
                                    }
                                    view.status = label("fromLog");
                                    view.error = false;
                                }
                            }))
                    })
                    .child(text),
                detail,
            ));
        }
        if shown == 0 {
            rows = rows.child(div().text_color(p.ink3).child(label("noCalls")))
        }
        let log_open = self.log_open;
        v_flex()
            .w_full()
            .flex_none()
            .border_t_1()
            .border_color(p.line)
            .when(log_open, |el| el.h(rems(11.)))
            .child(
                h_flex()
                    .w_full()
                    .h(px(30.))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .bg(p.panel2)
                    .when(log_open, |el| el.border_b_1().border_color(p.line))
                    .child(
                        h_flex()
                            .id("toggle-log")
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .items_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.log_open = !v.log_open;
                                cx.notify();
                            }))
                            .child(
                                crate::widgets::icon(
                                    if log_open { "chevDown" } else { "chevRight" },
                                    true,
                                    11.,
                                )
                                .flex_none()
                                .text_color(p.ink3),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(p.ink2)
                                    .child(format!("{} · {}", label("log"), self.records.len())),
                            ),
                    )
                    .when(log_open, |el| {
                        el.child(
                            button("host-only")
                                .small()
                                .quiet()
                                .label(label(if self.host.only {
                                    "hostBoth"
                                } else {
                                    "hostOnly"
                                }))
                                .render(p)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.host.only = !v.host.only;
                                    cx.notify()
                                })),
                        )
                        .child(
                            button("draw-log")
                                .disabled(self.host.only)
                                .quiet()
                                .small()
                                .label(label(if self.all_events {
                                    "hideDraw"
                                } else {
                                    "showDraw"
                                }))
                                .render(p)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.all_events = !v.all_events;
                                    cx.notify()
                                })),
                        )
                        .child(
                            button("export-trace")
                                .small()
                                .quiet()
                                .label(t("swf.live.save"))
                                .render(p)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    let records = v.records.clone();
                                    cx.spawn(async move |this, cx| {
                                        let result = cx
                                            .background_executor()
                                            .spawn(async move {
                                                let stamp = std::time::SystemTime::now()
                                                    .duration_since(std::time::UNIX_EPOCH)
                                                    .unwrap()
                                                    .as_millis();
                                                let path = transport::output()
                                                    .join(format!("trace-{stamp}.jsonl"));
                                                let data = records
                                                    .iter()
                                                    .map(|v| format!("{v}\n"))
                                                    .collect::<String>();
                                                fs::write(&path, data)
                                                    .map(|_| path.display().to_string())
                                            })
                                            .await;
                                        this.update(cx, |v, cx| {
                                            v.status = result.unwrap_or_else(|e| e.to_string());
                                            cx.notify()
                                        })
                                        .ok();
                                    })
                                    .detach()
                                })),
                        )
                    }),
            )
            .when(log_open, |el| el.child(div().flex_1().min_h_0().px_2().py_1().child(rows)))
    }
}
impl Render for Inspector {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(crate::theme::active_skin(), cx.theme().is_dark());
        let busy = self.busy();
        let has_preset = self.auto_init_plan().has_preset()
            || compatibility::resolve_auto_init(
                self.movie.audit,
                true,
                compatibility::auto_init_table(),
            )
            .has_preset();
        let sim_on = self.simulate_enabled && has_preset;
        let mut controls = h_flex()
            .flex_none()
            .w_full()
            .h(px(38.))
            .px_3()
            .gap_1()
            .items_center()
            .bg(p.panel2)
            .border_b_1()
            .border_color(p.line);
        for (op, key) in [
            (
                if self.paused { "resume" } else { "pause" },
                if self.paused {
                    "swf.live.resume"
                } else {
                    "swf.live.pause"
                },
            ),
            ("step", "swf.live.step"),
            ("reload", "swf.live.reload"),
        ] {
            controls = controls.child(
                button(op)
                    .small()
                    .quiet()
                    .label(t(key))
                    .disabled(busy)
                    .render(&p)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        match op {
                            "reload" => v.reload_with(ReloadMode::Current, w, cx),
                            _ => v.send(json!({"op":op})),
                        }
                        cx.notify()
                    })),
            );
        }
        controls = controls
            .child(div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(p.line))
            .child(
                button("size")
                    .small()
                    .quiet()
                    .label(t(if self.native_size {
                        "swf.live.fit"
                    } else {
                        "swf.live.size"
                    }))
                    .disabled(busy)
                    .render(&p)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.native_size = !v.native_size;
                        cx.notify()
                    })),
            )
            .child(crate::widgets::with_tip(
                h_flex()
                    .id("toggle-simulate")
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .h(px(26.))
                    .px(px(8.))
                    .rounded(p.radius_sm())
                    .cursor_pointer()
                    .when(!has_preset || busy, |el| el.opacity(0.45).cursor_default())
                    .when(has_preset && !busy, |el| {
                        el.hover(move |s| s.bg(p.hover)).on_click(cx.listener(
                            |v, _, w, cx| {
                                if v.busy() {
                                    return;
                                }
                                v.simulate_enabled = !v.simulate_enabled;
                                let mode = if v.simulate_enabled {
                                    ReloadMode::Current
                                } else {
                                    ReloadMode::Native
                                };
                                v.reload_with(mode, w, cx);
                                cx.notify();
                            },
                        ))
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(14.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if sim_on { p.accent } else { p.line2 })
                            .bg(if sim_on { p.accent } else { p.input })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(sim_on, |el| {
                                el.child(
                                    crate::widgets::icon("check", true, 10.)
                                        .text_color(p.accent_ink),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.ink2)
                            .whitespace_nowrap()
                            .child(label("simData")),
                    ),
                label(if has_preset {
                    "simDataTip"
                } else {
                    "noAutoPreset"
                }),
            ));
        if self.link.is_none() {
            controls = controls.child(
                button("retry")
                    .small()
                    .label(t("swf.live.retry"))
                    .render(&p)
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.start(w);
                        cx.notify()
                    })),
            );
        } else if self.auto_failed {
            controls = controls.child(
                button("retry-native")
                    .small()
                    .label(label("retryNative"))
                    .render(&p)
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.simulate_enabled = false;
                        v.reload_with(ReloadMode::Native, w, cx);
                        cx.notify()
                    })),
            );
        }
        controls = controls
            .child(div().flex_1())
            .child(
                button("capture")
                    .small()
                    .quiet()
                    .label(t("swf.live.shot"))
                    .disabled(busy)
                    .render(&p)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.send(json!({"op":"capture"}));
                        cx.notify()
                    })),
            )
            .child(
                div()
                    .id("toggle-debug")
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(p.radius_sm())
                    .border_1()
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .when(self.debug_open, |el| {
                        el.border_color(p.accent.opacity(0.45))
                            .bg(p.accent_soft)
                            .text_color(p.accent_text)
                            .font_weight(crate::widgets::W600)
                    })
                    .when(!self.debug_open, |el| {
                        el.border_color(p.line)
                            .bg(p.panel)
                            .text_color(p.ink2)
                            .hover(move |s| s.bg(p.hover))
                    })
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.debug_open = !v.debug_open;
                        cx.notify()
                    }))
                    .child(label(if self.debug_open {
                        "collapseDebug"
                    } else {
                        "expandDebug"
                    })),
            );

        let display_status = if self.status_is_ready && !self.error && !busy {
            self.ready_status()
        } else {
            self.status.clone()
        };
        let dot_color = if self.error {
            p.bad
        } else if self.status_is_ready {
            p.good
        } else {
            p.accent
        };
        let frame_meta = tf(
            "swf.live.frameMeta",
            &[
                self.number.to_string(),
                self.movie.size.0.to_string(),
                self.movie.size.1.to_string(),
            ],
        );
        let stage_footer = h_flex()
            .flex_none()
            .w_full()
            .h(px(30.))
            .px_3()
            .items_center()
            .gap_2()
            .bg(p.panel)
            .border_t_1()
            .border_color(p.line)
            .text_size(px(11.5))
            .child(div().flex_none().size(px(6.)).rounded_full().bg(dot_color))
            .child(crate::widgets::with_tip(
                div()
                    .id("stage-status")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if self.error { p.bad } else { p.ink2 })
                    .child(display_status.clone()),
                display_status,
            ))
            .when(self.error, |el| {
                el.child(
                    button("view-diag")
                        .small()
                        .quiet()
                        .label(t("swf.live.viewLog"))
                        .render(&p)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.debug_open = true;
                            v.log_open = true;
                            cx.notify()
                        })),
                )
            })
            .child(
                div()
                    .flex_none()
                    .font_family(crate::widgets::MONO_FONT)
                    .text_size(px(11.))
                    .text_color(p.ink3)
                    .child(frame_meta),
            );

        let preview_col = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(p.bg)
            .child(controls)
            .child(self.stage(cx))
            .child(stage_footer);

        let mut root = h_flex()
            .items_stretch()
            .flex_1()
            .size_full()
            .min_h_0()
            .text_size(px(12.))
            .child(preview_col);

        if self.debug_open {
            let mut tabs = h_flex()
                .flex_none()
                .w_full()
                .px_2()
                .py_2()
                .gap_1()
                .items_center()
                .flex_wrap()
                .bg(p.panel2)
                .border_b_1()
                .border_color(p.line);
            for (i, key) in [
                (0, "swf.live.tabCalls"),
                (3, "swf.live.tabQuick"),
                (2, "swf.live.tabPreset"),
                (5, "swf.live.tabSimEnv"),
                (1, "swf.live.tabHost"),
                (4, "swf.live.tabAudit"),
            ] {
                let active = i == self.tab;
                tabs = tabs.child(
                    div()
                        .id(("live-tab", i))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(p.radius_sm())
                        .text_size(px(12.))
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .when(active, |el| {
                            el.bg(p.panel)
                                .border_1()
                                .border_color(p.line2)
                                .text_color(p.ink)
                                .font_weight(crate::widgets::W600)
                        })
                        .when(!active, |el| {
                            el.text_color(p.ink3)
                                .hover(move |s| s.bg(p.hover).text_color(p.ink))
                        })
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.tab = i;
                            cx.notify()
                        }))
                        .child(t(key)),
                );
            }
            let right = if self.tab == 5 {
                self.sim_env_tab(&p, busy, cx)
            } else if self.tab == 4 {
                self.compatibility(&p)
            } else if self.tab == 3 {
                self.quick_form(&p, cx).into_any_element()
            } else if self.tab == 0 {
                self.form(&p, cx)
            } else if self.tab == 1 {
                self.host_form(&p, cx)
            } else {
                let running = self.replay.is_some();
                let has_rules = !self.shared_events.lock().unwrap().is_empty();
                let show_world = self.simulated_scene() || has_rules || self.world_inputs.is_some()
                    || self.shared_world.lock().unwrap().is_object();
                let editing_rules = self.rules_editor.clone();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .child(div().text_color(p.ink3).child(self.replay_help()))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Editor::new(&self.plan).h_full()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .items_center()
                            .child(
                                button("apply-live")
                                    .small()
                                    .primary()
                                    .disabled(busy && !running)
                                    .label(t(if running {
                                        "swf.live.abort"
                                    } else if self.simulated_scene() {
                                        "swf.live.simReplay"
                                    } else {
                                        "swf.live.replay"
                                    }))
                                    .render(&p)
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        if running {
                                            v.fail(t("swf.live.abort"));
                                        } else {
                                            v.reload_with(ReloadMode::ManualReplay, w, cx)
                                        }
                                        cx.notify()
                                    })),
                            )
                            .when(show_world, |el| {
                                el.child(
                                    button("reset-world")
                                        .small()
                                        .disabled(busy)
                                        .label(t("swf.live.worldReset"))
                                        .render(&p)
                                        .on_click(cx.listener(|v, _, w, cx| {
                                            v.world_inputs = None;
                                            *v.shared_world.lock().unwrap() = J::Null;
                                            v.reload_with(ReloadMode::Current, w, cx);
                                            cx.notify()
                                        })),
                                )
                            })
                            .child(
                                button("export-world")
                                    .small()
                                    .label(t("swf.live.worldExport"))
                                    .render(&p)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.export_world_dialog(cx);
                                    })),
                            )
                            .child(
                                button("import-world")
                                    .small()
                                    .disabled(busy)
                                    .label(t("swf.live.worldImport"))
                                    .render(&p)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.import_world_dialog(w, cx);
                                    })),
                            )
                            .child(
                                button("edit-world-rules")
                                    .small()
                                    .disabled(self.world_inputs.is_some())
                                    .label(t(if editing_rules.is_some() {
                                        "swf.live.worldRulesClose"
                                    } else {
                                        "swf.live.worldRulesEdit"
                                    }))
                                    .render(&p)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.rules_list = false;
                                        if v.rules_editor.is_some() {
                                            v.rules_editor = None;
                                        } else {
                                            let current = v.shared_events.lock().unwrap().clone();
                                            let text = serde_json::to_string_pretty(&current)
                                                .unwrap_or_else(|_| "[]".into());
                                            v.rules_editor = Some(
                                                cx.new(|cx| EditorState::new(w, cx).default_value(text)),
                                            );
                                        }
                                        cx.notify();
                                    })),
                            )
                            .when(show_world, |el| {
                                el.child(
                                    button("edit-world-state")
                                        .small()
                                        .disabled(busy || editing_rules.is_some())
                                        .label(t(if self.world_inputs.is_some() {
                                            "swf.live.worldCancel"
                                        } else {
                                            "swf.live.worldEdit"
                                        }))
                                        .render(&p)
                                        .on_click(cx.listener(|v, _, w, cx| v.toggle_world_inputs(w, cx))),
                                )
                            }),
                    )
                    .when_some(self.world_inputs.as_ref(), |el, fields| {
                        el.child(
                            h_flex()
                                .flex_none()
                                .flex_wrap()
                                .gap_2()
                                .items_center()
                                .child(t("swf.live.worldBalance"))
                                .child(div().w(rems(7.)).child(Input::new(&fields[0]).small()))
                                .child(t("swf.live.worldProgress"))
                                .child(div().w(rems(4.)).child(Input::new(&fields[1]).small()))
                                .child(
                                    button("apply-world-state")
                                        .small()
                                        .primary()
                                        .disabled(busy)
                                        .label(t("swf.live.worldApply"))
                                        .render(&p)
                                        .on_click(cx.listener(|v, _, w, cx| v.apply_world_inputs(w, cx))),
                                ),
                        )
                    })
                    .when_some(editing_rules, |el, editor| {
                        let draft = editor.clone();
                        let scene = &self.movie.rule_scene;
                        let sample_label = if scene_templates().get(scene).is_some() {
                            tf("swf.live.worldRulesSceneSample", std::slice::from_ref(scene))
                        } else {
                            t("swf.live.worldRulesSample")
                        };
                        el.child(
                            div()
                                .h(rems(9.))
                                .flex_none()
                                .child(if self.rules_list {
                                    self.rule_rows(&editor, &p, cx)
                                } else {
                                    Editor::new(&editor).h_full().into_any_element()
                                }),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .items_center()
                                .flex_none()
                                .child(
                                    button("apply-world-rules")
                                        .small()
                                        .primary()
                                        .disabled(busy)
                                        .label(t("swf.live.worldRulesApply"))
                                        .render(&p)
                                        .on_click(cx.listener(move |v, _, w, cx| {
                                            let raw = editor.read(cx).value();
                                            match parse_rules_json(&raw) {
                                                Ok(rules) => {
                                                    let count = rules.len();
                                                    *v.shared_events.lock().unwrap() = rules;
                                                    v.rules_editor = None;
                                                    v.error = false;
                                                    v.status = tf(
                                                        "swf.live.worldRulesApplied",
                                                        &[count.to_string()],
                                                    );
                                                    v.reload_with(ReloadMode::Current, w, cx);
                                                }
                                                Err(e) => v.fail(e),
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    button("toggle-rule-list")
                                        .small()
                                        .label(t(if self.rules_list {
                                            "swf.live.worldJSON"
                                        } else {
                                            "swf.live.worldList"
                                        }))
                                        .render(&p)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.rules_list = !v.rules_list;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    button("sample-world-rules")
                                        .small()
                                        .disabled(busy)
                                        .label(sample_label)
                                        .render(&p)
                                        .on_click(cx.listener(move |v, _, w, cx| {
                                            let raw = draft.read(cx).value();
                                            match insert_template(&raw, &v.movie.rule_scene) {
                                                Ok(Some(text)) => {
                                                    v.rules_editor = Some(cx.new(|cx| {
                                                        EditorState::new(w, cx).default_value(text)
                                                    }));
                                                    v.error = false;
                                                    v.status = t("swf.live.worldRulesDraft");
                                                }
                                                Ok(None) => {
                                                    v.error = false;
                                                    v.status = t("swf.live.worldRulesPresent");
                                                }
                                                Err(e) => v.fail(e),
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    button("clear-world-rules")
                                        .small()
                                        .disabled(busy)
                                        .label(t("swf.live.worldRulesClear"))
                                        .render(&p)
                                        .on_click(cx.listener(|v, _, w, cx| {
                                            v.shared_events.lock().unwrap().clear();
                                            v.rules_editor = None;
                                            v.error = false;
                                            v.status = t("swf.live.worldRulesCleared");
                                            v.reload_with(ReloadMode::Current, w, cx);
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when(show_world, |el| {
                        el.child(div().text_color(p.ink3).child(self.world_summary()))
                    })
                    .into_any_element()
            };
            root = root.child(
                v_flex()
                    .w(px(410.))
                    .min_w(px(350.))
                    .max_w(relative(0.46))
                    .min_h_0()
                    .bg(p.panel)
                    .border_l_1()
                    .border_color(p.line)
                    .child(tabs)
                    .child(div().flex_1().min_h_0().w_full().p_3().flex().flex_col().child(right))
                    .child(self.log(&p, cx)),
            );
        }
        root
    }
}

// Iggy owns the actual input field and selection. Use GPUI only to deliver
// committed native text (including IME results), never a composition preview.
impl EntityInputHandler for Inspector {
    fn text_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        _: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }
    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        None
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if self.ready && self.replay.is_none() && !text.is_empty() && text.len() <= 4096 {
            self.send(json!({"op":"input","kind":"text","text":text}));
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        _: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }
    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(
            point(bounds.left(), bounds.bottom() - px(16.)),
            size(px(1.), px(16.)),
        ))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

fn scene_templates() -> &'static J {
    static DATA: std::sync::OnceLock<J> = std::sync::OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("scene_templates.json")).expect("embedded scene templates")
    })
}

// A mod's filename can select a rule template, never a native worker or an audit result.
fn template_scene(name: &str, scene: &'static str) -> &'static str {
    if scene == "custom" {
        if let Some(stem) = std::path::Path::new(name).file_stem().and_then(|s| s.to_str()) {
            if let Some(key) = scene_templates().as_object().unwrap().keys()
                .find(|k| *k != "*" && k.eq_ignore_ascii_case(stem))
            {
                return key;
            }
        }
    }
    scene
}

fn starter_scene_event(scene: &str) -> J {
    let target = if scene.trim().is_empty() { "*" } else { scene.trim() };
    let library = scene_templates();
    let mut rules = library.get(target).unwrap_or(&library["*"]).clone();
    for rule in rules.as_array_mut().expect("template rule list") {
        rule["scene"] = json!(target);
    }
    rules
}

fn insert_template(raw: &str, scene: &str) -> Result<Option<String>, String> {
    let mut rules = parse_rules_json(raw)?;
    let before = rules.len();
    for rule in starter_scene_event(scene).as_array().unwrap() {
        if !rules.contains(rule) {
            rules.push(rule.clone());
        }
    }
    if rules.len() == before {
        return Ok(None);
    }
    let merged = J::Array(rules);
    iggy_preview::items::parse_scene_events(&merged)?;
    serde_json::to_string_pretty(&merged).map(Some).map_err(|e| e.to_string())
}

fn parse_rules_json(raw: &str) -> Result<Vec<J>, String> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Ok(vec![]);
    }
    let val: J = serde_json::from_str(trimmed).map_err(|e| e.to_string())?;
    iggy_preview::items::parse_scene_events(&val)?;
    Ok(val.as_array().cloned().unwrap_or_default())
}
fn export_world_pack(world: &J, events: &[J]) -> J {
    json!({
        "version": 1,
        "world": world,
        "sceneEvents": events,
    })
}
fn parse_world_pack(raw: &str) -> Result<(J, Vec<J>), String> {
    if raw.len() > 65536 {
        return Err("world pack exceeds 64 KiB".into());
    }
    let root: J = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| e.to_string())?;
    if root["version"].as_u64() != Some(1) {
        return Err("world pack version must be 1".into());
    }
    let world = root.get("world").cloned().unwrap_or(J::Null);
    if !world.is_null() && !world.is_object() {
        return Err("world field must be object or null".into());
    }
    let events_val = root.get("sceneEvents").cloned().unwrap_or(json!([]));
    iggy_preview::items::parse_scene_events(&events_val)?;
    let events = events_val.as_array().cloned().unwrap_or_default();
    Ok((world, events))
}
fn edit_world(state: &mut J, balance: &str, progress: &str) -> Result<(), &'static str> {
    let flux = balance.trim().parse::<u64>().ok().filter(|v| *v <= 999_999_999)
        .ok_or("swf.live.worldBalanceInvalid")?;
    let quest = progress.trim().parse::<u64>().ok().filter(|v| *v <= 10)
        .ok_or("swf.live.worldProgressInvalid")?;
    if !state.is_object() {
        *state = iggy_preview::items::WorldState::from_catalog(iggy_preview::items::catalog()).to_json();
    }
    state["flux"] = json!(flux);
    state["questProgress"] = json!(quest);
    Ok(())
}

fn world_summary_counts(state: &J) -> (u64, usize, usize) {
    let catalog = iggy_preview::items::catalog();
    let flux = state.get("flux").and_then(J::as_u64).unwrap_or(5000);
    let gear = state
        .get("equipped")
        .and_then(J::as_object)
        .map_or(catalog.initial_equipment.len(), |m| m.values().filter(|v| v.is_string()).count());
    let items = state
        .get("inventory")
        .and_then(J::as_object)
        .map_or(catalog.initial_inventory.len(), |m| m.len());
    (flux, gear, items)
}
fn format_world_summary(state: &J) -> String {
    let (flux, gear, items) = world_summary_counts(state);
    tf(
        "swf.live.worldSummary",
        &[
            flux.to_string(), gear.to_string(), items.to_string(),
            state["questProgress"].as_u64().unwrap_or(0).to_string(),
            state["soldListings"].as_array().map_or(0, Vec::len).to_string(),
        ],
    )
}
#[cfg(test)]
mod value_tests {
    use super::{parse_complex, projection, valid_step};
    use serde_json::json;
    #[test]
    fn typed_json_and_selected_fields() {
        assert_eq!(
            parse_complex("*", "undefined"),
            Some(json!({"$iggy":"undefined"}))
        );
        assert_eq!(
            parse_complex("*", r#""undefined""#),
            Some(json!("undefined"))
        );
        assert_eq!(parse_complex("Object", "null"), Some(json!(null)));
        assert!(parse_complex("Array", "{}").is_none());
        assert_eq!(
            projection("id,items.name,items.cost"),
            Some(json!({"id":null,"items":{"name":null,"cost":null}}))
        );
        assert!(projection("items..name").is_none());
        assert!(projection("a.b.c.d.e.f.g.h.i").is_none());
        assert!(valid_step(
            &json!({"invoke":"echo","args":[{"a":[null,1]}],"fields":{"a":[]},"expect":{"a":[null,1]}})
        ));
    }
    #[test]
    fn world_edits_validate_before_mutating_and_keep_inventory_and_purchases() {
        let mut state = json!(null);
        super::edit_world(&mut state, "0", "10").unwrap();
        assert_eq!(state["flux"], 0);
        assert_eq!(state["questProgress"], 10);
        assert!(state["inventory"].get("54").is_some());
        state["soldListings"] = json!([25]);
        let before = state.clone();
        for (balance, progress) in [("-1", "2"), ("1000000000", "0"), ("7", "11"), ("0", "")] {
            assert!(super::edit_world(&mut state, balance, progress).is_err());
            assert_eq!(state, before);
        }
        super::edit_world(&mut state, " 724 ", "3").unwrap();
        assert_eq!(state["soldListings"], before["soldListings"]);
        assert_eq!(state["inventory"], before["inventory"]);
    }

    #[test]
    fn world_summary_formats_default_and_populated_state() {
        assert_eq!(super::world_summary_counts(&json!(null)), (5000, 0, 25));
        assert_eq!(
            super::world_summary_counts(&json!({
                "flux": 4850,
                "equipped": {"weapon": "sword_ace", "hat": "hat_party"},
                "inventory": {"0": ["flux", 10], "1": ["crystal", 2]}
            })),
            (4850, 2, 2)
        );
    }
    #[test]
    fn world_pack_roundtrip_and_validation() {
        let rules = vec![json!({
            "scene": "*",
            "event": "RequestRedraw",
            "calls": [{"name": "setDamageText", "args": ["PR:$powerRank", 16777215]}]
        })];
        let world = json!({"flux": 4850, "equipped": {"weapon": "sword_ace"}});
        let raw = serde_json::to_string(&super::export_world_pack(&world, &rules)).unwrap();
        let (parsed_world, parsed_events) = super::parse_world_pack(&raw).unwrap();
        assert_eq!(parsed_world["flux"], 4850);
        assert_eq!(parsed_events.len(), 1);
        assert!(super::parse_world_pack(r#"{"version":2}"#).is_err());
        assert!(super::parse_world_pack(r#"{"version":1,"sceneEvents":[{"scene":"a","event":"b","calls":[],"extra":1}]}"#).is_err());
    }
    #[test]
    fn template_drafts_preserve_other_rules_and_validate_before_applying() {
        assert_eq!(super::template_scene("DPSUI.swf", "custom"), "dpsui");
        assert_eq!(super::template_scene("DPSUI.swf", "chat"), "chat");
        assert_eq!(super::template_scene("other.swf", "custom"), "custom");
        for scene in super::scene_templates().as_object().unwrap().keys() {
            let text = super::insert_template("[]", scene).unwrap().unwrap();
            assert!(super::insert_template(&text, scene).unwrap().is_none());
        }
        let raw = r#"[{"scene":"chat","event":"OnExecute","calls":[]}]"#;
        let merged = super::insert_template(raw, "dpsui").unwrap().unwrap();
        let rules = super::parse_rules_json(&merged).unwrap();
        assert_eq!(rules[0]["scene"], "chat");
        assert_eq!(rules[1]["calls"][1]["name"], "setDpsText");
        assert!(super::insert_template("[", "dpsui").is_err());
    }

    #[test]
    fn replay_failure_outcome_restores_input_on_auto_and_captures_on_manual() {
        use super::{replay_failure_outcome, ReplayOrigin};
        let (auto_failed, is_ready, op, status) =
            replay_failure_outcome(ReplayOrigin::Auto, 3, "boom");
        assert!(auto_failed);
        assert!(!is_ready);
        assert_eq!(op, "resume");
        assert!(status.contains("boom"));

        let (auto_failed, is_ready, op, status) =
            replay_failure_outcome(ReplayOrigin::Manual, 3, "boom");
        assert!(!auto_failed);
        assert!(!is_ready);
        assert_eq!(op, "capture");
        assert_eq!(status, "#3 · boom");
    }

    #[test]
    fn build_replay_and_duplicate_ready_guards() {
        use super::{build_replay, is_duplicate_ready, ReplayOrigin};
        use std::collections::VecDeque;
        assert!(build_replay(VecDeque::new(), vec![], ReplayOrigin::Auto).is_err());
        assert!(build_replay(VecDeque::from(vec![json!({"bad":1})]), vec![], ReplayOrigin::Auto).is_err());
        let ok = build_replay(
            VecDeque::from(vec![json!({"advanceFrames":5}), json!({"invoke":"noop","args":[]})]),
            vec![],
            ReplayOrigin::Auto,
        )
        .unwrap();
        assert_eq!(ok.origin, ReplayOrigin::Auto);
        assert_eq!(ok.total, 2);
        assert_eq!(ok.index, 0);
        assert!(!is_duplicate_ready(false, 0, 1));
        assert!(!is_duplicate_ready(true, 1, 2));
        assert!(is_duplicate_ready(true, 2, 2));
    }

    #[test]
    fn rules_editor_helpers_validate_starter_and_reject_bad() {
        let s1 = serde_json::to_string(&super::starter_scene_event("dpsui")).unwrap();
        let parsed1 = super::parse_rules_json(&s1).unwrap();
        assert_eq!(parsed1.len(), 1);
        assert_eq!(parsed1[0]["scene"], "dpsui");
        let s2 = serde_json::to_string(&super::starter_scene_event("")).unwrap();
        assert_eq!(super::parse_rules_json(&s2).unwrap()[0]["scene"], "*");
        assert!(super::parse_rules_json("   ").unwrap().is_empty());
        assert!(super::parse_rules_json(r#"[{"scene":"a","event":"b","calls":[],"extra":1}]"#).is_err());
    }
}
