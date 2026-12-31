//! Private JSON-lines channel. Only the player thread touches Iggy.
//! Callbacks copy borrowed strings and enqueue records without doing pipe I/O.
use super::*;
use serde_json::{json, Value as J};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io::{self, BufRead},
    sync::mpsc::{sync_channel, Receiver, TryRecvError},
    time::Instant,
};

#[path = "adapter.rs"]
mod adapter;
#[path = "dynamic_host.rs"]
mod dynamic_host;
#[cfg(feature = "embedded")]
#[path = "host_scene.rs"]
mod host_scene;
struct Session {
    world: dynamic_host::World,
    world_seed: J,
    scene_hint: String,
    scene_events: J,
    full: bool,
    audit: bool,
    simulate: bool,
    platform_override: bool,
    args_hint: Option<(J, Option<J>)>,
    result_hint: Option<(J, Option<J>)>,
    commands: Receiver<J>,
    local_chat: bool,
    chat_echo: Option<String>,
    mod_cfg_saved: std::collections::BTreeMap<String, String>,
    signatures: Vec<J>,
    rules: J,
    host_state: String,
    probing: bool,
    current: J,
    session: u64,
    frame: u64,
    seq: u64,
    parent: Option<u64>,
    warnings: Vec<String>,
    pending: VecDeque<J>,
    dropped: u64,
}
thread_local! {static DEBUG:RefCell<Option<Session>>=const{RefCell::new(None)};}
fn with<T>(f: impl FnOnce(&mut Session) -> T) -> Option<T> {
    DEBUG.with_borrow_mut(|s| s.as_mut().map(f))
}
pub fn active() -> bool {
    DEBUG.with_borrow(|s| s.is_some())
}
fn send(mut v: J) {
    let line = v.to_string();
    if line.len() >= 32760 && v["event"] != "catalog" {
        for k in ["args", "fields", "result"] {
            v[k] = J::Null;
        }
        v["error"] = json!("值超过 32 KiB 日志限制，请缩小返回字段范围");
        println!("@@{v}");
    } else {
        println!("@@{line}");
    }
}
pub fn start(bytes: &[u8]) {
    if std::env::args().nth(5).as_deref() != Some("panel") {
        return;
    }
    let signatures = signatures::scan(bytes);
    let (tx, commands) = sync_channel(16);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(v) = serde_json::from_str::<J>(&line) else {
                continue;
            };
            if tx.send(v).is_err() {
                break;
            }
        }
    });
    send(json!({"event":"catalog","functions":signatures}));
    let config = commands.recv().expect("panel closed");

    DEBUG.replace(Some(Session {
        world: Default::default(),
        world_seed: config.get("world").cloned().unwrap_or(J::Null),
        scene_hint: config["scene"].as_str().unwrap_or("").to_owned(),
        scene_events: config.get("sceneEvents").cloned().unwrap_or(J::Null),
        full: config["full"] == true,
        simulate: config["simulate"] == true,
        platform_override: false,
        audit: config["audit"] == true,
        args_hint: None,
        result_hint: None,
        commands,
        signatures,
        rules: checked_rules(&config["rules"]),
        host_state: host_rules::INITIAL.into(),
        probing: false,
        current: J::Null,
        local_chat: config["localChat"] == true,
        chat_echo: None,
        mod_cfg_saved: Default::default(),
        session: 0,
        frame: 0,
        seq: 0,
        parent: None,
        warnings: vec![],
        pending: VecDeque::new(),
        dropped: 0,
    }));
}
pub fn reset(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut error = None;
    let mut fixture: Option<Vec<u8>> = None;
    with(|s| {
        s.platform_override = false;
        s.world = Default::default();
        let locale_json = {
            #[cfg(feature = "embedded")]
            {
                super::embedded::ASSETS
                    .get()
                    .map(|a| a.item_locale.clone())
                    .unwrap_or(J::Null)
            }
            #[cfg(not(feature = "embedded"))]
            {
                J::Null
            }
        };
        let seed = s.world_seed.clone();
        let extra = s.scene_events.clone();
        s.world.hydrate(&seed, &locale_json, &extra);
        if extra.as_array().is_some_and(|a| !a.is_empty()) && !s.scene_hint.is_empty() {
            s.world.scene = s.scene_hint.clone();
        }
    });
    let mut resources: Vec<String> = vec![];
    #[cfg(feature = "embedded")]
    if with(|s| s.simulate) == Some(true) {
        if let Some(scene) = host_scene::identify(bytes) {
            if scene == "eulaui" {
                with(|s| s.platform_override = true);
            }
            if matches!(scene, "forge" | "escapewindow") {
                with(|s| s.platform_override = true);
            } else {
                let mut icons = String::new();
                if crate::items::catalog().uses_icons(scene) {
                    (icons, resources) = super::embedded::item_icons::load();
                }
                fixture = host_scene::prepare(bytes, scene, &icons)
                    .map_err(|e| error = Some(e))
                    .ok();
                if fixture.is_some() {
                    with(|s| s.world.scene = scene.to_owned());
                }
            }
        }
    }
    let copy = if with(|s| s.full) == Some(true) {
        adapter::copy(fixture.as_deref().unwrap_or(bytes))
            .map_err(|e| error = Some(e))
            .ok()
    } else {
        None
    };
    with(|s| {
        s.session += 1;
        s.host_state = host_rules::INITIAL.into();
        s.frame = 0;
        s.chat_echo = None;
        s.mod_cfg_saved.clear();
        s.warnings.clear();
        s.full = copy.is_some();
        s.args_hint = None;
        s.result_hint = None;
        send(
            json!({"event":"start","session":s.session,"full":s.full,"resources":resources,"simulated":fixture.is_some()||s.platform_override,"adapterError":error}),
        );
    });
    copy.or(fixture)
}
pub fn publish() {
    #[cfg(feature = "embedded")]
    if super::desktop() {
        with(|s| {
            if !s.audit || (s.session == 1 && matches!(s.frame, 0 | 5 | 12 | 30)) {
                super::embedded::publish(s.session, s.frame)
            }
        });
    }
}
pub fn frame() {
    if with(|s| {
        s.frame += 1;
        s.audit
    }) == Some(true)
    {
        // Timer-based panels need elapsed time even when stepping via stdin.
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
pub fn warning(message: String) {
    with(|s| {
        if super::desktop() && message.starts_with("Iggy Warning: Tried to use font ") {
            s.record(json!({"dir":"Iggy","name":"font warning","result":message}));
            return;
        }
        if s.probing
            && message.contains("IggyValuePath result of")
            && message.contains("was undef in IggyValueGetType")
        {
            s.record(json!({"dir":"Iggy","name":"rule projection","result":message}));
            return;
        }
        if s.warnings.len() < 8 {
            s.warnings.push(message.clone());
        }
        s.record(json!({"dir":"Iggy","name":"warning","error":message}));
    });
}
impl Session {
    fn record(&mut self, mut v: J) {
        if v["id"].is_null() {
            self.seq += 1;
            v["id"] = json!(self.seq);
            v["parent"] = json!(self.parent);
        }
        v["frame"] = json!(self.frame);
        v["session"] = json!(self.session);
        v["event"] = json!("trace");
        if self.pending.len() >= if self.audit { 4096 } else { 512 } {
            self.pending.pop_front();
            self.dropped += 1;
        }
        v["lost"] = json!(self.dropped);
        self.pending.push_back(v);
    }
}
#[cfg(feature = "embedded")]
pub fn texture(id: &str, w: usize, h: usize, result: &str) {
    with(|s| {
        s.record(json!({"dir":"GDraw","name":"texture","args":[w,h,id],"result":result,"us":0}))
    });
}
pub fn flush() {
    with(|s| {
        for v in s.pending.drain(..) {
            send(v);
        }
    });
}
pub fn completed(action: usize, detail: &str) {
    if active() {
        flush();
        send(json!({"event":"control","action":action,"detail":detail}));
    }
}
pub fn ready() {
    flush();
    with(|s| send(json!({"event":"ready","session":s.session})));
}
unsafe fn decode(v: &Value) -> J {
    match v.tag {
        1 => json!({"$iggy":"undefined"}),
        2 => J::Null,
        // Iggy writes a 32-bit Boolean. The upper half of the union can
        // contain data from a previous value, including for false.
        3 => json!(std::ptr::addr_of!(v.data).cast::<u32>().read() != 0),
        4 if f64::from_bits(v.data).is_finite() => json!(f64::from_bits(v.data)),
        5 | 6 if v.len == 0 => json!(""),
        5 if v.data != 0 && v.len <= 65536 => json!(String::from_utf8_lossy(
            std::slice::from_raw_parts(v.data as *const u8, v.len as usize)
        )),
        6 if v.data != 0 && v.len <= 65536 && v.data % 2 == 0 => json!(String::from_utf16_lossy(
            std::slice::from_raw_parts(v.data as *const u16, v.len as usize)
        )),
        _ => json!({"unsupported_tag":v.tag}),
    }
}
fn checked_rules(r: &J) -> J {
    if r.as_array().is_some_and(|a| host_rules::valid_list(a)) {
        r.clone()
    } else {
        json!([])
    }
}
unsafe fn decoded(player: P, v: &Value, hint: &J) -> Result<J, String> {
    match v.tag {
        1 => Ok(json!({"$iggy":"undefined"})),
        10 | 11 => values::read(player, v, hint),
        _ => Ok(decode(v)),
    }
}
pub type SetDouble = unsafe extern "C" fn(P, P, P, f64) -> i32;
pub unsafe fn respond(s: &State, player: P, r: P, name: &str, m: &Message) -> i32 {
    let now = Instant::now();
    if name == adapter::NOTICE && with(|d| d.full) == Some(true) {
        adapter::notice(player, m);
        return 1;
    }
    let automatic = with(|d| d.args_hint.take())
        .flatten()
        .filter(|(n, _)| n == name);
    let state = with(|d| d.host_state.clone()).unwrap_or_default();
    let raw = std::slice::from_raw_parts(m.args.as_ptr(), m.count as usize);
    let mut read_error = None;
    let automatic = automatic.and_then(|(_, shape)| {
        if shape.is_none() {
            read_error = Some("对象字段解析超出限制".to_string());
        }
        shape
    });
    let decode_args = |hint: &J| {
        let mut error = None;
        let args = raw
            .iter()
            .enumerate()
            .map(|(i, v)| {
                decoded(player, v, &hint[i]).unwrap_or_else(|e| {
                    error = Some(e);
                    json!({"$iggy":"unreadable"})
                })
            })
            .collect::<Vec<_>>();
        (args, error)
    };
    // A rejected native projection must not hide keys needed by an earlier rule.
    let candidates = with(|d| {
        d.rules
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, r)| host_rules::eligible(r, name, &state, raw.len()))
            .map(|(i, r)| (i + 1, r.clone()))
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    let mut rule = None;
    let mut cache = None;
    with(|d| d.probing = automatic.is_none());
    for (id, row) in candidates {
        let hint = automatic.clone().unwrap_or_else(|| host_rules::shape(&row));
        let (prev, args, err) = cache.get_or_insert_with(|| {
            let (a, e) = decode_args(&hint);
            (hint.clone(), a, e)
        });
        if *prev != hint {
            (*args, *err) = decode_args(&hint);
            *prev = hint;
        }
        if err.is_none() && read_error.is_none() && host_rules::matches(&row, args) {
            rule = Some((id, row));
            break;
        }
    }
    with(|d| d.probing = false);
    let (args, err) = if rule.is_some() {
        let (_, args, err) = cache.unwrap();
        (args, err)
    } else {
        decode_args(&automatic.unwrap_or_default())
    };
    read_error = read_error.or(err);
    let rule_id = rule.as_ref().map(|(id, _)| *id);
    let next = rule
        .as_ref()
        .and_then(|(_, row)| row["next"].as_str())
        .unwrap_or(&state);
    let mut source = "内置";
    let mut error = None;
    let result = if let Some((_, row)) = &rule {
        source = "自定义";
        row["value"].clone()
    } else if let Some(result) = with(|d| d.world.event(name, &args)).flatten() {
        source = "动态宿主";
        result
    } else {
        match name {
            "OnExecute" if with(|d| d.local_chat && d.parent.is_none()) == Some(true) => {
                source = "本地预览";
                let message = args
                    .first()
                    .and_then(J::as_str)
                    .filter(|s| !s.trim().is_empty() && s.len() <= 4096);
                if let Some(text) = message {
                    with(|d| d.chat_echo = Some(text.to_owned()));
                }
                json!(message.is_some())
            }
            "UIComponent.OnSaveConfig" => {
                source = "本地预览";
                if let (Some(swf), Some(key), Some(val)) = (
                    args.first().and_then(J::as_str),
                    args.get(1).and_then(J::as_str),
                    args.get(2).and_then(J::as_str),
                ) {
                    if val.len() <= 16384 {
                        with(|d| {
                            if d.mod_cfg_saved.len() < 256 {
                                d.mod_cfg_saved.insert(format!("{swf}:{key}"), val.to_owned());
                            }
                        });
                    }
                }
                json!(true)
            }
            // AS3 ignores the immediate result. Data arrives through the
            // ordered replay callbacks after returning from Iggy.
            "GetSectionData"
            | "GetMetaSectionData"
            | "GetListingsRange"
            | "GetSellListingsRange"
            | "requestListingPrice"
            | "GetRowData"
            | "SetShownSlots" => {
                source = "离线请求";
                json!({"$iggy":"undefined"})
            }
            "OnSlotLeave"
            | "SelectNode"
            | "OnConfigured"
            | "COLLECTIONS.CONFIGURED"
            | "SetFocused"
            | "RequestRedraw"
            | "Configured"
            | "UpdateVisibleItemCount"
            | "LEADERBOARDS.CONFIGURED"
            | "OnModeChanged"
            | "OnSaveFilters"
            | "OnSaveSellFilters"
            | "NOTIFY_RESIZED"
            | "OnDifficultySelected"
            | "TweenComplete"
            | "ESCAPE_WINDOW.CONFIGURED" => {
                source = "离线通知";
                json!({"$iggy":"undefined"})
            }
            "Width" => json!(1280),
            "Height" => json!(720),
            #[cfg(feature = "embedded")]
            "GetLocale" => json!(super::embedded::ASSETS.get().map_or("en", |a| a.locale)),
            #[cfg(not(feature = "embedded"))]
            "GetLocale" => json!("en"),
            "GetPlatform" if s.console || with(|d| d.platform_override) == Some(true) => {
                json!("ps4")
            }
            "GetPlatform" | "GetRunningSystem" => json!("windows"),
            "IsNX" | "IsFullKey" | "UIComponent.CheckTextureExists" => json!(false),
            "CheckUpgradeAvailability" | "CheckEmotesCount" => json!(0),
            // Redesigned Gems announces its root during construction. The
            // call ignores the result. A preview must never transfer game items.
            "BeginTransfer"
            | "OnAutocomplete"
            | "OnBuyInsuranceItem"
            | "OnChatFadeComplete"
            | "OnCloseSocialMenu"
            | "OnCycleInputHistory"
            | "OnCycleWhisperTarget"
            | "OnDropOntoSlot"
            | "OnExecute"
            | "OnInsuranceItemSelected"
            | "OnOpenQuickChatSettings"
            | "OnPlayerInteractOptionSelected"
            | "OnRequestClose"
            | "OnRequestContextMenu"
            | "OnSetUpClubMembersList"
            | "OnSetUpClubsList"
            | "OnSetUpEmotesList"
            | "OnSetUpFriendsList"
            | "OnSetUpNearbyPlayersList"
            | "OnSetUpRecentChatList"
            | "OnShowTab"
            | "OnTabAutocomplete"
            | "OnTransferSlot"
            | "OnUpgradeRequest"
            | "POST_RTPC_SOUND_EVENT"
            | "POST_SOUND_EVENT"
            | "SLOT.ACTIVATE"
            | "SLOT.DRAG_START"
            | "SLOT.POINTER_ENTER"
            | "SLOT.POINTER_LEAVE"
            | "TOOLTIP.HIDE"
            | "TOOLTIP.SHOW"
            | "UIComponent.OnHideTooltip"
            | "UIComponent.OnShowTooltip"
            | "UIComponent.OnTextfieldFocusIn"
            | "UIComponent.OnTextfieldFocusOut" => {
                source = "仅记录";
                json!(0)
            }
            _ => {
                source = "缺失";
                error = Some("未配置宿主响应，兼容返回 0");
                json!(0)
            }
        }
    };
    let status = match &result {
        J::String(t) => (s.text)(r, null_mut(), null_mut(), t.as_ptr(), t.len() as u32),
        J::Bool(b) => (s.set_bool)(r, null_mut(), null_mut(), i32::from(*b)),
        J::Number(n) => (s.set_double)(r, null_mut(), null_mut(), n.as_f64().unwrap()),
        _ => i32::from(values::respond(player, r, &result).is_ok()),
    };
    if status != 1 {
        error = Some("宿主返回写入失败");
    }
    let error = read_error.or_else(|| error.map(str::to_owned));
    with(|d| {
        if error.is_none() {
            d.host_state = next.to_owned();
        }
        d.record(json!({"dir":"SWF → Rust","rule":rule_id,"state":state,"after":d.host_state,"name":name,"args":args,"result":result,"source":source,"error":error,"us":now.elapsed().as_micros()}))
    });
    status
}

pub unsafe fn invoke(
    player: P,
    name: &str,
    args: &[Value],
    call: impl FnOnce(&mut Value) -> i32,
) -> (i32, Value) {
    let mut out = Value::default();
    let id = with(|d| {
        d.seq += 1;
        d.parent = Some(d.seq);
        d.result_hint = None;
        d.warnings.clear();
        d.seq
    });
    let now = Instant::now();
    let code = call(&mut out);
    let us = now.elapsed().as_micros();
    if let Some(id) = id {
        let (cmd, is_void) = with(|d| {
            (
                d.current.take(),
                d.signatures
                    .iter()
                    .any(|f| f["name"] == name && f["returns"] == "void"),
            )
        })
        .unwrap();
        let observed = with(|d| d.result_hint.take())
            .flatten()
            .filter(|(n, _)| n == name);
        let invalid = matches!(observed, Some((_, None)));
        let auto = observed.and_then(|(_, v)| v);
        let hint = cmd
            .get("fields")
            .filter(|v| !v.is_null())
            .or(auto.as_ref())
            .or_else(|| {
                if code != 0 {
                    return None;
                }
                let index = values::echoed(args, &out)?;
                cmd["args"].get(index)
            })
            .unwrap_or(&J::Null);
        let result = if code != 0 {
            Ok(J::Null)
        } else if invalid && hint.is_null() {
            Err("对象循环引用或超出解析限制".into())
        } else if out.tag == 1 && is_void {
            Ok(json!({"type":"void"}))
        } else {
            decoded(player, &out, hint)
        };
        let args = cmd
            .get("args")
            .cloned()
            .unwrap_or_else(|| J::Array(args.iter().map(|v| decode(v)).collect()));
        with(|d| {
            d.parent = None;
            let error = if !d.warnings.is_empty() {
                Some(d.warnings.join(" / "))
            } else if code != 0 {
                Some(format!("当前不可用或执行失败 (Iggy {code})"))
            } else {
                result.as_ref().err().cloned()
            };
            let result = result.unwrap_or_default();
            d.record(json!({"id":id,"dir":"Rust → SWF","dynamic":cmd["dynamic"]==true,"name":name,"args":args,"fields":hint,"result":result,"tag":out.tag,"status":code,"us":us,"error":error}));
        });
    }
    (code, out)
}

fn encode(ty: &str, a: &J) -> Result<Value, String> {
    let invalid = || format!("需要 {ty} 类型或数值超出范围");
    match ty {
        "String" => {
            let t = a
                .as_str()
                .filter(|t| t.len() <= 65536)
                .ok_or_else(invalid)?;
            Ok(Value {
                tag: 5,
                data: t.as_ptr() as u64,
                len: t.len() as u32,
                ..Value::default()
            })
        }
        "Event" if a.is_null() => Ok(Value {
            tag: 2,
            ..Value::default()
        }),
        "Boolean" => Ok(boolean(a.as_bool().ok_or_else(invalid)?)),
        "Number" | "int" | "uint" => {
            let n = a.as_f64().filter(|n| n.is_finite()).ok_or_else(invalid)?;
            if (ty == "int" && (n.fract() != 0. || n < i32::MIN as f64 || n > i32::MAX as f64))
                || (ty == "uint" && (n.fract() != 0. || n < 0. || n > u32::MAX as f64))
            {
                return Err(invalid());
            }
            Ok(Value {
                tag: 4,
                data: n.to_bits(),
                ..Value::default()
            })
        }
        _ => Err(format!("暂不支持 {ty}")),
    }
}
unsafe fn validate(
    player: P,
    meta: Option<J>,
    cmd: &J,
    keep: &mut Vec<values::Owned>,
) -> Result<Vec<Value>, String> {
    let _name = cmd["name"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains('\0'))
        .ok_or("无效函数名")?;
    let args = cmd["args"].as_array().ok_or("需要参数列表")?;
    if cmd.to_string().len() > 24576 {
        return Err("调用参数及字段模板超过 24 KiB".into());
    }
    let params = meta.as_ref().and_then(|f| f["params"].as_array());
    if cmd.get("fields").is_some_and(|f| !values::valid(f)) {
        return Err("无效的对象字段模板".into());
    }
    if args.len() > 32
        || params.is_some_and(|p| {
            args.len() > p.len() || p[args.len()..].iter().any(|v| v.get("default").is_none())
        })
    {
        return Err("参数数量不匹配".into());
    }
    args.iter()
        .enumerate()
        .map(|(i, a)| {
            let ty = params.and_then(|p| p[i]["type"].as_str()).unwrap_or("*");
            if matches!(ty, "Object" | "Array" | "*") {
                if a.is_null() || values::undefined(a) {
                    return Ok(Value {
                        tag: if a.is_null() { 2 } else { 1 },
                        ..Default::default()
                    });
                }
                if ty == "Array" && !a.is_array() {
                    return Err(format!("arg{i} 需要数组"));
                }
                if a.is_array() || a.is_object() {
                    let r = values::Owned::input(player, a)?;
                    let arg = r.arg();
                    keep.push(r);
                    return Ok(arg);
                }
                let actual = if a.is_boolean() {
                    "Boolean"
                } else if a.is_string() {
                    "String"
                } else {
                    "Number"
                };
                return encode(actual, a);
            }
            encode(ty, a).map_err(|e| format!("arg{i} {e}"))
        })
        .collect()
}
unsafe fn prepare(player: P, cmd: &J, keep: &mut Vec<values::Owned>) -> Result<Vec<Value>, String> {
    let meta = with(|s| {
        s.signatures
            .iter()
            .find(|f| f["name"] == cmd["name"])
            .cloned()
    })
    .flatten();
    let args = validate(player, meta, cmd, keep)?;
    with(|s| s.current = cmd.clone());
    Ok(args)
}
pub unsafe fn poll(player: P, mut invoke: impl FnMut(&str, &[Value])) -> usize {
    flush();
    // Defer the local echo until dispatch has returned. Never re-enter Iggy
    // from its ExternalInterface callback or interpret text as a game command.
    if let Some(text) = with(|d| d.chat_echo.take()).flatten() {
        for cmd in [
            json!({"name":"addMessage","args":[0,"Local","Preview",text,16777215,16763955,false,true,false]}),
            json!({"name":"setInput","args":[""]}),
        ] {
            let mut keep = vec![];
            if let Ok(args) = prepare(player, &cmd, &mut keep) {
                invoke(cmd["name"].as_str().unwrap(), &args);
            }
        }
    }
    // Drain at most one page plus icons and follow-ups. Never execute recursively in respond().
    for _ in 0..32 {
        let Some(cmd) = with(|s| s.world.pending.pop_front()).flatten() else {
            break;
        };
        let mut keep = Vec::new();
        match prepare(player, &cmd, &mut keep) {
            Ok(args) => invoke(cmd["name"].as_str().unwrap(), &args),
            Err(error) => {
                with(|d| {
                    d.record(json!({"dir":"Rust → SWF","name":cmd["name"],"args":cmd["args"],"source":"动态宿主","error":error}))
                });
            }
        }
    }
    if let Some(state) = with(|s| s.world.take_world_update()).flatten() {
        send(json!({"event":"world","state":state}));
    }
    let Some(command) = with(|d| d.commands.try_recv()) else {
        return 0;
    };
    let cmd = match command {
        Ok(v) => v,
        Err(TryRecvError::Empty) => return 0,
        Err(_) => return 5,
    };
    let op = cmd["op"].as_str().unwrap_or("");
    match op {
        "close" => return 5,
        "input" => {
            if with(|s| cmd["session"] == s.session) == Some(true) {
                super::input::remote(&cmd);
            }
            return 0;
        }
        "reload" => {
            with(|d| {
                d.rules = checked_rules(&cmd["rules"]);
                d.full = cmd["full"] == true;
                d.simulate = cmd["simulate"] == true;
                if let Some(world) = cmd.get("world") {
                    d.world_seed = world.clone();
                }
                if let Some(scene) = cmd["scene"].as_str() {
                    d.scene_hint = scene.to_owned();
                }
                if let Some(events) = cmd.get("sceneEvents") {
                    d.scene_events = events.clone();
                }
            });
            return 3;
        }
        "capture" => return 4,
        "step" => return 2,
        "pause" => return 6,
        "resume" => return 7,
        "play" => return 1,
        "hide" => return 8,
        "show" => return 9,
        _ => {}
    }
    let mut keep = vec![];
    let before = values::count(player);
    let prepared = if with(|s| cmd["session"] == s.session) == Some(true) {
        prepare(player, &cmd, &mut keep)
    } else {
        Err("会话已变化".into())
    };
    let mut reply = match prepared {
        Err(e) => {
            let v = json!({"dir":"Rust → SWF","name":cmd["name"],"args":cmd["args"],"error":e,"source":"参数检查"});
            with(|s| s.record(v.clone()));
            v
        }
        Ok(args) => {
            with(|s| s.world.begin_invoke());
            invoke(cmd["name"].as_str().unwrap(), &args);
            with(|s| s.pending.back().cloned().unwrap()).unwrap()
        }
    };
    flush();
    drop(keep);
    reply["refsBefore"] = json!(before);
    reply["refsAfter"] = json!(values::count(player));
    reply["event"] = json!("reply");
    reply["request"] = cmd["request"].clone();
    send(reply);
    0
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rule_arguments() {
        assert!(host_rules::matches_args(
            &json!([0, ""]),
            &[json!(0.0), json!("")]
        ));
        assert!(!host_rules::matches_args(&json!([false]), &[json!(0.0)]));
        assert!(!host_rules::matches_args(&json!([]), &[json!("")]));
    }
    #[test]
    fn limits() {
        assert!(encode("int", &json!(2147483648u32)).is_err());
        assert!(encode("uint", &json!(-1)).is_err());
        assert!(encode("Boolean", &json!(0)).is_err());
        assert!(encode("Number", &json!("1")).is_err());
        assert!(encode("String", &json!("")).is_ok());
    }
}

#[cfg(test)]
mod boolean_tests {
    use super::*;

    #[test]
    fn boolean_ignores_unused_union_bytes() {
        let mut value = boolean(false);
        value.data = 0xDEAD_BEEF_0000_0000;
        assert_eq!(unsafe { decode(&value) }, json!(false));
        value.data |= 1;
        assert_eq!(unsafe { decode(&value) }, json!(true));
    }
}
