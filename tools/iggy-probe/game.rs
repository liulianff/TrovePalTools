//! Run through game.ps1, using only the pinned x64 Iggy build and original SWFs.
//! FFI layouts are inferred from this binary. No other SDK versions are assumed compatible.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
compile_error!("Requires Windows x64");
use std::{
    ffi::{c_char, c_void, CStr},
    os::windows::ffi::OsStrExt,
    ptr::null_mut,
};
type P = *mut c_void;
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(path: *const u16, file: P, flags: u32) -> P;
    fn GetProcAddress(module: P, name: *const c_char) -> P;
    fn SetErrorMode(mode: u32) -> u32;
}
#[derive(Default, Debug, Copy, Clone)]
#[repr(C)]
struct Value {
    tag: u32,
    pad: u32,
    raw: u64,
    data: u64,
    len: u32,
    reserved: u32,
}
#[repr(C)]
struct Message {
    name: *const c_char,
    extra: u64,
    count: u32,
    pad: u32,
    args: [Value; 0],
}
const _: () =
    assert!(std::mem::size_of::<Value>() == 32 && std::mem::offset_of!(Message, args) == 24);
type ResultPath = unsafe extern "C" fn(P) -> P;
type SetInt = unsafe extern "C" fn(P, P, P, i32) -> i32;
type SetText = unsafe extern "C" fn(P, P, P, *const u8, u32) -> i32;
struct State {
    path: ResultPath,
    #[cfg(feature = "live")]
    set_bool: SetInt,
    #[cfg(feature = "live")]
    set_double: bridge::SetDouble,
    set: SetInt,
    text: SetText,
    console: bool,
    queries: u8,
    focus: bool,
    slots: Option<Vec<i32>>,
    failed: bool,
}
unsafe extern "C" fn callback(ctx: P, p: P, m: *const Message) -> i32 {
    // ValuePath reads may execute a movie getter. Do not alias the mutable
    // callback context if that getter calls ExternalInterface recursively.
    thread_local! {static INSIDE:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
    if INSIDE.replace(true) {
        return 0;
    }
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            INSIDE.set(false);
        }
    }
    let _guard = Leave;
    let s = &mut *ctx.cast::<State>();
    let name = CStr::from_ptr((*m).name).to_string_lossy();
    let r = (s.path)(p);
    let v = match name.as_ref() {
        "Width" => 1280,
        "Height" => 720,
        _ => 0,
    };
    let t = match name.as_ref() {
        "GetPlatform" => {
            if s.console {
                "ps4"
            } else {
                "windows"
            }
        }
        "GetRunningSystem" => "windows",
        "GetLocale" => "en",
        _ => "",
    };
    s.queries |= match name.as_ref() {
        "Height" => 1,
        "GetPlatform" => 2,
        "GetLocale" => 4,
        "GetRunningSystem" => 8,
        _ => 0,
    };
    if r.is_null() {
        s.failed = true;
        return 0;
    }
    #[cfg(feature = "live")]
    let custom = bridge::active().then(|| bridge::respond(s, p, r, &name, &*m));
    #[cfg(not(feature = "live"))]
    let custom: Option<i32> = None;
    let status = custom.unwrap_or_else(|| {
        if t.is_empty() {
            (s.set)(r, null_mut(), null_mut(), v)
        } else {
            (s.text)(r, null_mut(), null_mut(), t.as_ptr(), t.len() as u32)
        }
    });
    s.failed |= status != 1;
    if (*m).count > 0 {
        let base = std::ptr::addr_of!((*m).args).cast::<Value>();
        let mut vals = Vec::new();
        for i in 0..(*m).count as usize {
            let a = base.add(i);
            if (*a).tag == 4 {
                vals.push(f64::from_bits((*a).data));
            }
        }
        if name != "SLOT.POINTER_LEAVE" || !vals.is_empty() {
            eprintln!("event {name} {vals:?}");
        }
        match name.as_ref() {
            "UIComponent.OnTextfieldFocusIn" => {
                s.focus = vals.len() == 4 && vals[2] > 0. && vals[3] > 0.
            }
            "SLOT.POINTER_ENTER" if vals.len() == 3 => {
                if let Some(slots) = &mut s.slots {
                    slots.push(vals[0] as i32)
                }
            }
            _ => {}
        }
    }
    1
}
fn num(n: i32) -> Value {
    Value {
        tag: 4,
        data: (n as f64).to_bits(),
        ..Value::default()
    }
}
fn boolean(n: bool) -> Value {
    Value {
        tag: 3,
        data: n as u64,
        ..Value::default()
    }
}
fn text(t: &'static str) -> Value {
    Value {
        tag: 5,
        data: t.as_ptr() as u64,
        len: t.len() as u32,
        ..Value::default()
    }
}
static WARNINGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
unsafe extern "C" fn unused() -> usize {
    0
}
include!("draw.rs");
#[repr(C)]
struct Utf8 {
    ptr: *const u8,
    len: i32,
}
// Box<str> keeps each string's heap address stable across HashMap rehashes until dict drops after shutdown().
type Dictionary = std::collections::HashMap<String, Box<str>>;
unsafe extern "C" fn translate(ctx: P, input: *const Utf8, output: *mut Utf8) -> i32 {
    if input.is_null() || output.is_null() || (*input).ptr.is_null() || (*input).len <= 0 {
        return 0;
    }
    let bytes = std::slice::from_raw_parts((*input).ptr, (*input).len as usize);
    if let Ok(key) = std::str::from_utf8(bytes) {
        let dict = &mut *ctx.cast::<Dictionary>();
        if key.starts_with('<') && !dict.contains_key(key) {
            if let Some(start) = key.find(">$") {
                let token = &key[start + 1..];
                if let Some((k, _)) = token.split_once('<') {
                    if let Some(value) = dict.get(k) {
                        let rendered = key.replace(k, value);
                        dict.insert(key.to_owned(), rendered.into_boxed_str());
                    }
                }
            }
        }
        if let Some(value) = dict.get(key) {
            (*output).ptr = value.as_ptr();
            (*output).len = value.len() as i32;
            return 1;
        }
    }
    0
}
unsafe extern "C" fn field(ctx: P, input: *const Utf8, output: *mut Utf8, _: P) -> i32 {
    translate(ctx, input, output)
}
unsafe extern "C" fn release(_: P, _: P) {} // Strings are borrowed until shutdown.
#[cfg(feature = "live")]
mod bridge;
#[cfg(feature = "live")]
pub mod host_rules;
#[cfg(feature = "live")]
pub mod items;
#[cfg(feature = "live")]
mod input;
#[cfg(feature = "live")]
mod live;
#[cfg(feature = "live")]
mod signatures;
#[cfg(feature = "live")]
pub mod values;

#[cfg(feature = "embedded")]
pub mod embedded;
#[cfg(feature = "embedded")]
pub mod sandbox;
#[cfg(feature = "live")]
fn desktop() -> bool {
    #[cfg(feature = "embedded")]
    {
        embedded::ASSETS.get().is_some()
    }
    #[cfg(not(feature = "embedded"))]
    {
        false
    }
}

pub fn main() {
    #[cfg(feature = "live")]
    if std::env::args().nth(1).as_deref() == Some("--signatures") {
        let data = std::fs::read(std::env::args_os().nth(2).unwrap()).unwrap();
        println!("{}", serde_json::json!(signatures::scan(&data)));
        return;
    }
    #[cfg(feature = "live")]
    let mut window = live::Window::new();

    unsafe {
        SetErrorMode(0x8003);
        let path =
            std::path::PathBuf::from(std::env::args_os().nth(1).unwrap_or_else(|| {
                r"D:\Game\Steam\steamapps\common\Trove\Games\Trove\Live".into()
            }))
            .join("iggy_w64.dll");
        #[cfg(feature = "embedded")]
        let path = embedded::ASSETS
            .get()
            .map(|s| s.path.clone())
            .unwrap_or(path);
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        eprintln!("Loading {}", path.display());
        let h = LoadLibraryExW(wide.as_ptr(), null_mut(), 0x900);
        assert!(!h.is_null(), "{}", std::io::Error::last_os_error());
        macro_rules! api {
            ($name:literal,$ty:ty) => {{
                let addr = GetProcAddress(h, concat!("Iggy", $name, "\0").as_ptr().cast());
                assert!(!addr.is_null(), $name);
                std::mem::transmute::<P, $ty>(addr)
            }};
        }

        #[cfg(feature = "live")]
        values::init(h);
        let init = api!("Init", unsafe extern "C" fn(P));
        let register = api!(
            "SetAS3ExternalFunctionCallbackUTF8",
            unsafe extern "C" fn(unsafe extern "C" fn(P, P, *const Message) -> i32, P)
        );
        let create = api!(
            "PlayerCreateFromMemory",
            unsafe extern "C" fn(*const u8, u32, P) -> P
        );
        let tick = api!("PlayerInitializeAndTickRS", unsafe extern "C" fn(P));
        let fast = api!(
            "PlayerCreateFastNameUTF8",
            unsafe extern "C" fn(P, *const u8, i32) -> P
        );
        let call = api!(
            "PlayerCallFunctionRS",
            unsafe extern "C" fn(P, *mut Value, P, u32, *const Value) -> i32
        );
        let destroy = api!("PlayerDestroy", unsafe extern "C" fn(P));
        let shutdown = api!("Shutdown", unsafe extern "C" fn());
        let mut state = State {
            path: api!("PlayerCallbackResultPath", ResultPath),
            #[cfg(feature = "live")]
            set_bool: api!("ValueSetBooleanRS", SetInt),
            #[cfg(feature = "live")]
            set_double: api!("ValueSetF64RS", bridge::SetDouble),
            set: api!("ValueSetS32RS", SetInt),
            text: api!("ValueSetStringUTF8RS", SetText),
            console: std::env::args().nth(2).as_deref() == Some("console"),
            queries: 0,
            focus: false,
            slots: None,
            failed: false,
        };
        init(null_mut());
        let configure = api!("ConfigureBool", unsafe extern "C" fn(i32, i32));
        // Mirror Trove_x64.exe initialization before loading SWF version 11.
        configure(1, 1);
        configure(4, 1);
        unsafe extern "C" fn warning(_: P, _: P, n: u32, text: *const c_char) {
            #[cfg(feature = "live")]
            if bridge::active() {
                bridge::warning(CStr::from_ptr(text).to_string_lossy().into_owned());
                return;
            }
            WARNINGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            eprintln!("warning {n} {:?}", CStr::from_ptr(text));
        }
        api!(
            "SetWarningCallback",
            unsafe extern "C" fn(unsafe extern "C" fn(P, P, u32, *const c_char), P)
        )(warning, null_mut());
        register(callback, (&raw mut state).cast());
        // Observed x64 GDraw slots. Draw filter contents directly without a blur pass.
        unsafe extern "C" fn available() -> i32 {
            1
        }
        let mut table = [unused as P; 35];
        table[0] = start as P;
        table[1] = begin as P;
        table[8] = draw as P;
        table[9] = tex as P;
        table[11] = commit as P;
        table[12] = alloc as P;
        table[14] = commit as P;
        table[15] = has_texture as P;
        table[16] = has_mesh as P;
        table[18] = free_texture as P;
        table[19] = free_mesh as P;
        table[21] = patch as P;
        table[23] = available as P;
        api!("SetGDraw", unsafe extern "C" fn(*const P))(table.as_ptr());
        let font = std::fs::read("C:/Windows/Fonts/times.ttf").unwrap();
        let install = api!(
            "FontInstallTruetypeUTF8",
            unsafe extern "C" fn(*const u8, u32, *const u8, i32, u32) -> P
        );
        assert!(!install(font.as_ptr(), 0, b"Times New Roman\0".as_ptr(), -1, 0).is_null());
        let arial = std::fs::read("C:/Windows/Fonts/arial.ttf").unwrap();
        assert!(!install(arial.as_ptr(), 0, b"Arial\0".as_ptr(), -1, 0).is_null());
        #[cfg(feature = "live")]
        let fallback = if desktop() || std::env::args().nth(2).as_deref() == Some("chat") {
            std::fs::read("C:/Windows/Fonts/simhei.ttf").ok()
        } else {
            None
        };
        #[cfg(feature = "live")]
        if let Some(bytes) = &fallback {
            assert!(!install(bytes.as_ptr(), 0, b"SimHei\0".as_ptr(), -1, 0).is_null());
            api!(
                "FontSetFallbackFontUTF8",
                unsafe extern "C" fn(*const u8, i32, i32)
            )(b"SimHei\0".as_ptr(), 6, 0);
            eprintln!("UI fallback font SimHei");
        }
        #[cfg(feature = "embedded")]
        let aliases = [b"Open Sans\0".as_slice(), b"Open Sans Bold\0".as_slice()];
        #[cfg(feature = "embedded")]
        if desktop() && embedded::identify(embedded::ASSETS.get().unwrap().swf.as_slice()).is_none()
        {
            for name in aliases {
                install(arial.as_ptr(), 0, name.as_ptr(), -1, 0);
            }
        }
        let mut translations = None;
        #[cfg(feature = "embedded")]
        if let Some(a) = embedded::ASSETS.get() {
            translations = Some(a.text.clone());
        }
        let mut dict: Dictionary = translations
            .take()
            .unwrap_or_else(|| std::fs::read_to_string("en.tsv").unwrap())
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(k, v)| (k.to_owned(), v.to_owned().into_boxed_str()))
            .collect();
        let ptr = (&raw mut dict).cast();
        type Translator = unsafe extern "C" fn(P, P, P, P);
        api!("SetRuntimeTranslationFunctionUTF8", Translator)(
            translate as P,
            ptr,
            release as P,
            null_mut(),
        );
        api!("SetTextfieldTranslationFunctionUTF8", Translator)(
            field as P,
            ptr,
            release as P,
            null_mut(),
        );
        let lib = api!(
            "LibraryCreateFromMemory",
            unsafe extern "C" fn(*const u8, *const u8, u32, P) -> i32
        );
        let free = api!("LibraryDestroy", unsafe extern "C" fn(i32));
        let mut assets = None;
        #[cfg(feature = "embedded")]
        if let Some(a) = embedded::ASSETS.get() {
            assets = Some((a.shared.clone(), a.swf.clone()));
        }
        let (shared, movie) = assets
            .take()
            .unwrap_or_else(|| (std::fs::read("uixbshared.swf").unwrap(), vec![]));
        let l = lib(
            b"SharedLibraryController\0".as_ptr(),
            shared.as_ptr(),
            shared.len() as u32,
            null_mut(),
        );
        eprintln!("library {l}");
        assert!(l >= 0);
        let which = std::env::args().nth(2).unwrap();
        assert!(!movie.is_empty() || matches!(which.as_str(), "chat" | "gems" | "console"));
        let swf = if !movie.is_empty() {
            movie
        } else {
            std::fs::read(if which == "chat" {
                "chat.swf"
            } else {
                "gems.swf"
            })
            .unwrap()
        };
        #[cfg(feature = "live")]
        bridge::start(&swf);
        loop {
            #[cfg(feature = "live")]
            let preview_copy = bridge::reset(&swf);
            #[cfg(feature = "live")]
            let swf = preview_copy.as_deref().unwrap_or(&swf);
            state.queries = 0;
            state.focus = false;
            state.failed = false;
            state.slots = state.console.then(Vec::new);
            let p = create(swf.as_ptr(), swf.len() as u32, null_mut());
            eprintln!("player {p:p}");
            assert!(!p.is_null());
            tick(p);
            eprintln!("init done");
            #[cfg(feature = "live")]
            let size = if which == "chat" {
                (792, 720)
            } else {
                (396, 720)
            };
            #[cfg(feature = "embedded")]
            let size = if desktop() {
                let (w, h) = embedded::movie_size(&which, &swf);
                (w as i32, h as i32)
            } else {
                size
            };
            #[cfg(not(feature = "live"))]
            let size = if which == "chat" {
                (880, 800)
            } else {
                (844, 1536)
            };
            api!("PlayerSetDisplaySize", unsafe extern "C" fn(P, i32, i32))(p, size.0, size.1);
            let frames = || {
                for _ in 0..4 {
                    api!("PlayerDraw", unsafe extern "C" fn(P))(p);
                    api!("PlayerTickRS", unsafe extern "C" fn(P))(p);
                }
            };
            frames();
            #[cfg(not(feature = "live"))]
            save(&format!("{which}-before"));
            let expect = |v: Value, n: f64| {
                assert_eq!(v.tag, 4);
                assert_eq!(f64::from_bits(v.data), n);
            };
            let invoke = |name: &str, args: &[Value]| {
                let id = fast(p, name.as_ptr(), name.len() as i32);
                let perform = |out: &mut Value| call(p, out, id, args.len() as u32, args.as_ptr());
                #[cfg(feature = "live")]
                let (status, out) = bridge::invoke(p, name, args, perform);
                #[cfg(not(feature = "live"))]
                let (status, out) = {
                    let mut out = Value::default();
                    (perform(&mut out), out)
                };
                eprintln!(
                    "{name} status {status} tag {} number {}",
                    out.tag,
                    if out.tag == 4 {
                        f64::from_bits(out.data)
                    } else {
                        0.
                    }
                );
                #[cfg(feature = "live")]
                if bridge::active() {
                    return out;
                }
                assert_eq!(status, 0, "{name} failed");
                out
            };
            #[cfg(feature = "live")]
            let debug = bridge::active();
            #[cfg(not(feature = "live"))]
            let debug = false;
            if !debug {
                if which == "chat" {
                    expect(invoke("addTab", &[text("General")]), 1.);
                    expect(invoke("addTab", &[text("Trade")]), 2.);
                    invoke("onSetActive", &[boolean(true)]);
                    let messages = [
                        "Hello Iggy!",
                        "Testing ExternalInterface",
                        "Trove chat is online.",
                    ];
                    let history = cfg!(feature = "live")
                        && std::env::args().nth(4).as_deref() == Some("history");
                    for msg in messages
                        .into_iter()
                        .cycle()
                        .take(if history { 30 } else { 3 })
                    {
                        invoke(
                            "addMessage",
                            &[
                                num(0),
                                text("World"),
                                text("TrovePal"),
                                text(msg),
                                num(16777215),
                                num(0xffcc33),
                                boolean(false),
                                boolean(true),
                                boolean(false),
                            ],
                        );
                    }
                } else {
                    invoke("setGemKarma", &[num(65), num(100)]);
                    invoke(
                        "setFuseState",
                        &[
                            boolean(true),
                            text("Upgrade"),
                            text("Success chance: 85%"),
                            num(15),
                            num(1500),
                            num(2),
                            num(1),
                            boolean(true),
                            text("Select a booster"),
                            num(-1),
                            boolean(true),
                            num(0),
                        ],
                    );
                    for (key, value) in [
                        ("Physical Damage", "1,250"),
                        ("Critical Damage", "32%"),
                        ("Maximum Health", "5,000"),
                    ] {
                        invoke(
                            "addStat",
                            &[text(key), text(value), boolean(false), boolean(false)],
                        );
                    }
                    invoke("setPatronStatus", &[boolean(true)]);
                    if which == "console" {
                        expect(invoke("getCurrentSlotId", &[]), 0.);
                        invoke("moveSelection", &[num(1), num(0)]);
                        expect(invoke("getCurrentSlotId", &[]), 7.);
                    }
                }
            }
            frames();
            api!("PlayerDraw", unsafe extern "C" fn(P))(p);
            #[cfg(not(feature = "live"))]
            save(&which);
            if !debug && state.console {
                assert_eq!(state.slots.take().unwrap(), [0, 7]);
            }
            #[cfg(feature = "live")]
            let events = {
                use input::{Api, Event, Simple, Unary};
                api!("PlayerEnableMouseProcessing", unsafe extern "C" fn(P, i32))(p, 1);
                Api {
                    motion: api!(
                        "MakeEventMouseMove",
                        unsafe extern "C" fn(*mut Event, i32, i32)
                    ),
                    button: api!("MakeEventMouseButton", Unary),
                    wheel: api!("MakeEventMouseWheel", unsafe extern "C" fn(*mut Event, i16)),
                    key: api!(
                        "MakeEventKey",
                        unsafe extern "C" fn(*mut Event, i32, i32, i32)
                    ),
                    character: api!("MakeEventChar", Unary),
                    activate: api!("MakeEventActivate", Unary),
                    blur: api!("MakeEventFocusLost", Simple),
                    leave: api!("MakeEventMouseLeave", Simple),
                    dispatch: api!(
                        "PlayerDispatchEventRS",
                        unsafe extern "C" fn(P, *const Event, P) -> i32
                    ),
                    editing: api!(
                        "PlayerHasFocusedEditableTextfield",
                        unsafe extern "C" fn(P) -> i32
                    ),
                }
            };
            #[cfg(feature = "live")]
            let reload = window.play(
                &which,
                &events,
                p,
                |name, args| {
                    invoke(name, args);
                },
                |steps| {
                    // ChatLogView exposes scrolling to the host via Chat.onAdjustScrollPos.
                    if which == "chat" {
                        invoke("onAdjustScrollPos", &[num(-8 * i32::from(steps))]);
                    }
                },
                || {
                    api!("PlayerTickRS", unsafe extern "C" fn(P))(p);
                    api!("PlayerDraw", unsafe extern "C" fn(P))(p);
                },
            );
            #[cfg(not(feature = "live"))]
            let reload = false;
            #[cfg(feature = "live")]
            if which == "chat" && std::env::args().nth(5).as_deref() == Some("test-input") {
                let out = invoke("getInput", &[]);
                assert_eq!(out.tag, 6);
                assert!(out.data != 0 && out.len < 128);
                let units = std::slice::from_raw_parts(out.data as *const u16, out.len as usize);
                assert!(
                    units.iter().copied().eq("rs 中文".encode_utf16()),
                    "unexpected chat input"
                );
                eprintln!("PASS chat UTF-16 readback");
            }
            #[cfg(feature = "live")]
            if bridge::active() {
                eprintln!("Iggy refs before destroy={}", values::count(p));
            }
            destroy(p);
            SCREEN.with_borrow(Canvas::report);
            if !debug {
                assert_eq!(state.queries, 15);
                assert!(!state.failed);
                if which == "chat" {
                    assert!(state.focus);
                }
            }
            assert_eq!(WARNINGS.load(std::sync::atomic::Ordering::Relaxed), 0);
            if !reload {
                break;
            }
        }
        free(l);
        api!("FlushInstalledFonts", unsafe extern "C" fn())();
        let remove = api!("FontRemoveUTF8", unsafe extern "C" fn(*const u8, i32, i32));
        for font in [b"Arial\0".as_slice(), b"Times New Roman\0"] {
            remove(font.as_ptr(), -1, 0);
        }
        #[cfg(feature = "live")]
        if fallback.is_some() {
            remove(b"SimHei\0".as_ptr(), -1, 0);
        }
        #[cfg(feature = "embedded")]
        if desktop() && embedded::identify(embedded::ASSETS.get().unwrap().swf.as_slice()).is_none()
        {
            for name in aliases {
                remove(name.as_ptr(), -1, 0);
            }
        }
        shutdown();
        #[cfg(feature = "embedded")]
        if desktop() {
            SCREEN.with_borrow(|s| {
                println!(
                    "resources created={} released={} meshes={} textures={} bytes={}",
                    s.created,
                    s.released,
                    s.meshes.len(),
                    s.textures.len(),
                    s.bytes()
                )
            });
        }
        SCREEN.with_borrow(Canvas::report);
        SCREEN.with_borrow(|s| {
            if desktop() {
                println!("draw triangles={} skipped={}", s.triangles, s.skipped);
            }
            // An idle overlay or shared library can legitimately draw nothing.
            if !desktop() {
                assert!(s.triangles > 0);
            }
            assert_eq!(s.created, s.released, "unreleased GDraw resources");
            assert!(s.meshes.is_empty() && s.textures.is_empty() && s.skipped == 0);
        });
        println!("PASS {which}: shutdown and resource checks");
    }
}

#[cfg(test)]
mod game_tests {
    use super::*;

    #[test]
    fn translate_pointers_survive_hashmap_rehash() {
        let mut dict: Dictionary = Dictionary::new();
        dict.insert(
            "$k".to_owned(),
            "hello-iggy-value".to_owned().into_boxed_str(),
        );
        let first_key = "$k";
        let input = Utf8 {
            ptr: first_key.as_ptr(),
            len: first_key.len() as i32,
        };
        let mut first_out = Utf8 {
            ptr: std::ptr::null(),
            len: 0,
        };
        let ctx = (&raw mut dict).cast::<c_void>();
        unsafe {
            assert_eq!(translate(ctx, &input, &mut first_out), 1);
            let saved_ptr = first_out.ptr;
            let saved_len = first_out.len;
            assert!(!saved_ptr.is_null());
            let initial_cap = dict.capacity();
            for i in 0..300 {
                let dynamic = format!("<font id='{i}'>$k</font>");
                let din = Utf8 {
                    ptr: dynamic.as_ptr(),
                    len: dynamic.len() as i32,
                };
                let mut dout = Utf8 {
                    ptr: std::ptr::null(),
                    len: 0,
                };
                assert_eq!(translate(ctx, &din, &mut dout), 1);
                let text =
                    std::str::from_utf8(std::slice::from_raw_parts(dout.ptr, dout.len as usize))
                        .unwrap();
                assert_eq!(text, format!("<font id='{i}'>hello-iggy-value</font>"));
            }
            assert!(dict.capacity() > initial_cap);
            let mut again_out = Utf8 {
                ptr: std::ptr::null(),
                len: 0,
            };
            assert_eq!(translate(ctx, &input, &mut again_out), 1);
            assert_eq!(again_out.ptr, saved_ptr);
            assert_eq!(again_out.len, saved_len);
            let saved =
                std::str::from_utf8(std::slice::from_raw_parts(saved_ptr, saved_len as usize))
                    .unwrap();
            assert_eq!(saved, "hello-iggy-value");
        }
    }
}
