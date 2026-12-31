//! Win32 messages are queued on the window thread and delivered outside WndProc.
use super::P;
use std::{cell::RefCell, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::ScreenToClient,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Debug)]
pub enum Input {
    Move(i32, i32),
    Button(i32),
    Wheel(i16),
    Key(i32, i32),
    Char(char),
    Activate(i32),
    Blur,
    Leave,
}

// Storage for the pinned DLL's event constructors. Only the kind is read by Rust.
#[repr(C, align(8))]
pub struct Event(pub [i32; 6]);
pub type Unary = unsafe extern "C" fn(*mut Event, i32);
pub type Simple = unsafe extern "C" fn(*mut Event);
pub struct Api {
    pub motion: unsafe extern "C" fn(*mut Event, i32, i32),
    pub button: Unary,
    pub wheel: unsafe extern "C" fn(*mut Event, i16),
    pub key: unsafe extern "C" fn(*mut Event, i32, i32, i32),
    pub character: Unary,
    pub activate: Unary,
    pub blur: Simple,
    pub leave: Simple,
    pub dispatch: unsafe extern "C" fn(P, *const Event, P) -> i32,
    pub editing: unsafe extern "C" fn(P) -> i32,
}
impl Api {
    pub unsafe fn drain(&self, p: P, scroll: &mut impl FnMut(i16)) {
        let events = STATE.with_borrow_mut(|s| std::mem::take(&mut s.queue));
        for input in events {
            let mut e = Event([0; 6]);
            match input {
                Input::Move(x, y) => (self.motion)(&mut e, x, y),
                Input::Button(kind) => (self.button)(&mut e, kind),
                Input::Wheel(delta) => (self.wheel)(&mut e, delta),
                Input::Key(kind, vk) => (self.key)(&mut e, kind, vk, 0),
                Input::Char(c) => (self.character)(&mut e, c as i32),
                Input::Activate(kind) => (self.activate)(&mut e, kind),
                Input::Blur => (self.blur)(&mut e),
                Input::Leave => (self.leave)(&mut e),
            }
            if e.0[0] != 0 {
                (self.dispatch)(p, &e, null_mut());
                if let Input::Wheel(steps) = input {
                    scroll(steps);
                }
                if matches!(
                    input,
                    Input::Button(_) | Input::Wheel(_) | Input::Blur | Input::Leave
                ) {
                    eprintln!("input {input:?} editable={}", (self.editing)(p));
                }
            }
        }
    }
}
pub fn viewport(w: i32, h: i32, sw: i32, sh: i32) -> (i32, i32, i32, i32) {
    let scale = (w as f64 / sw as f64).min(h as f64 / sh as f64);
    let (dw, dh) = (
        (sw as f64 * scale).round() as i32,
        (sh as f64 * scale).round() as i32,
    );
    ((w - dw) / 2, (h - dh) / 2, dw, dh)
}
#[derive(Default)]
struct State {
    queue: Vec<Input>,
    inside: bool,
    buttons: u8,
    routed: bool,
    keys: Vec<i32>,
    high: Option<u16>,
    wheel: i32,
}
impl State {
    fn leave(&mut self) {
        // Leave alone keeps the previous hit target for button-up in this build.
        if self.inside {
            self.queue.push(Input::Move(-1, -1));
            self.queue.push(Input::Leave);
        }
        self.inside = false;
        self.wheel = 0;
    }
    fn cancel(&mut self) {
        self.leave();
        for (bit, kind) in [(1, 2), (2, 4)] {
            if self.buttons & bit != 0 {
                self.queue.push(Input::Button(kind));
            }
        }
        self.buttons = 0;
        for key in self.keys.drain(..) {
            self.queue.push(Input::Key(9, key));
        }
        self.routed = false;
        self.high = None;
        self.queue.push(Input::Blur);
    }
    fn unit(&mut self, u: u16) {
        let high = self.high.take();
        match u {
            0xd800..=0xdbff => self.high = Some(u),
            0xdc00..=0xdfff => {
                if let Some(h) = high {
                    if let Ok(c) = char::decode_utf16([h, u]).next().unwrap() {
                        self.queue.push(Input::Char(c));
                    }
                }
            }
            32..=0xffff => self
                .queue
                .push(Input::Char(char::from_u32(u as u32).unwrap())),
            _ => {}
        }
    }
}
thread_local! { static STATE:RefCell<State>=RefCell::default(); }
pub fn routed() -> bool {
    STATE.with_borrow(|s| s.routed)
}
unsafe fn release(hwnd: HWND) {
    if GetCapture() == hwnd {
        ReleaseCapture();
    }
}
pub unsafe fn reset(hwnd: HWND) {
    STATE.replace(State::default());
    release(hwnd);
}
pub unsafe fn handle(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
    match msg {
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
        | WM_MOUSEWHEEL => {
            let mut point = POINT {
                x: lp as i16 as i32,
                y: (lp >> 16) as i16 as i32,
            };
            if msg == WM_MOUSEWHEEL {
                ScreenToClient(hwnd, &mut point);
            }
            let mut area = RECT::default();
            GetClientRect(hwnd, &mut area);
            let (sw, sh) = super::SCREEN.with_borrow(|s| (s.w as i32, s.h as i32));
            if sw <= 0 || sh <= 0 {
                return true;
            }
            let (left, top, dw, dh) = viewport(area.right, area.bottom, sw, sh);
            let (x, y) = (point.x - left, point.y - top);
            let inside = x >= 0 && x < dw && y >= 0 && y < dh;
            let down = matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN);
            if msg == WM_MOUSEMOVE && inside && !STATE.with_borrow(|s| s.inside) {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as _,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
            }
            let held = STATE.with_borrow_mut(|s| {
                if inside {
                    s.inside = true;
                    let m = Input::Move(x * sw / dw, y * sh / dh);
                    if let Some(last @ Input::Move(..)) = s.queue.last_mut() {
                        *last = m;
                    } else {
                        s.queue.push(m);
                    }
                } else {
                    s.leave();
                }
                let (bit, kind) = if matches!(msg, WM_RBUTTONDOWN | WM_RBUTTONUP) {
                    (2, 3)
                } else {
                    (1, 1)
                };
                if down && inside {
                    s.routed = true;
                    s.buttons |= bit;
                    s.queue.push(Input::Button(kind));
                } else if matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP) && s.buttons & bit != 0 {
                    s.buttons &= !bit;
                    s.queue.push(Input::Button(kind + 1));
                } else if msg == WM_MOUSEWHEEL && inside {
                    s.wheel += (wp >> 16) as i16 as i32;
                    let steps = s.wheel / 120;
                    s.wheel %= 120;
                    if steps != 0 {
                        s.queue.push(Input::Wheel(steps as i16));
                    }
                }
                s.buttons != 0
            });
            if down && inside {
                SetCapture(hwnd);
            } else if !held && matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP) {
                release(hwnd);
            }
        }
        0x02a3 => STATE.with_borrow_mut(State::leave), // WM_MOUSELEAVE
        WM_SETFOCUS => STATE.with_borrow_mut(|s| s.queue.push(Input::Activate(12))),
        WM_CAPTURECHANGED if STATE.with_borrow(|s| s.buttons != 0) => {
            STATE.with_borrow_mut(State::cancel)
        }
        WM_KILLFOCUS | WM_CANCELMODE => {
            STATE.with_borrow_mut(|s| {
                s.cancel();
                if msg == WM_KILLFOCUS {
                    s.queue.push(Input::Activate(13));
                }
            });
            release(hwnd);
            return false;
        }
        WM_KEYDOWN if wp == 27 && routed() => {
            STATE.with_borrow_mut(State::cancel);
            release(hwnd);
        }
        // Verified against AS3 KEY_DOWN (OnAutocomplete) and repeated Backspace.
        WM_KEYDOWN | WM_KEYUP if routed() && wp <= 255 => STATE.with_borrow_mut(|s| {
            let vk = wp as i32;
            if msg == WM_KEYDOWN {
                if !s.keys.contains(&vk) {
                    s.keys.push(vk);
                }
                for _ in 0..(lp as u16).max(1) {
                    s.queue.push(Input::Key(10, vk));
                }
            } else if let Some(i) = s.keys.iter().position(|k| *k == vk) {
                s.keys.swap_remove(i);
                s.queue.push(Input::Key(9, vk));
            }
        }),
        WM_CHAR if routed() => STATE.with_borrow_mut(|s| {
            for _ in 0..(lp as u16).max(1) {
                s.unit(wp as u16);
            }
        }),
        _ => return false,
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_input() {
        let mut state = State::default();
        for unit in "中😀\r".encode_utf16().chain([0xdc00]) {
            state.unit(unit);
        }
        assert!(matches!(
            state.queue.as_slice(),
            [Input::Char('中'), Input::Char('😀')]
        ));
    }

    #[test]
    fn cancel_drag_before_button_up() {
        let mut state = State {
            inside: true,
            buttons: 1,
            routed: true,
            keys: vec![82],
            ..Default::default()
        };
        state.cancel();
        assert!(matches!(
            state.queue.as_slice(),
            [
                Input::Move(-1, -1),
                Input::Leave,
                Input::Button(2),
                Input::Key(9, 82),
                Input::Blur
            ]
        ));
        assert!(!state.routed && state.buttons == 0 && state.keys.is_empty());
    }

    #[test]
    fn viewport_letterboxing() {
        assert_eq!(viewport(1280, 720, 396, 720), (442, 0, 396, 720));
        assert_eq!(viewport(396, 900, 396, 720), (0, 90, 396, 720));
        assert_eq!(viewport(1280, 1080, 396, 720), (343, 0, 594, 1080));
    }
}

// Coordinates are already scaled to the player by the GPUI image bounds.
pub fn remote(v: &serde_json::Value) {
    STATE.with_borrow_mut(|s| {
        let x = v["x"].as_i64().unwrap_or(-1) as i32;
        let y = v["y"].as_i64().unwrap_or(-1) as i32;
        let code = v["code"].as_i64().unwrap_or_default() as i32;
        let kind = v["kind"].as_str().unwrap_or("");
        if matches!(kind, "move" | "down" | "up" | "wheel") {
            if x >= 0 && y >= 0 {
                s.queue.push(Input::Move(x, y));
                s.inside = true;
            } else {
                s.leave();
            }
        }
        match kind {
            "down" | "up" => {
                let bit = if code == 3 { 2 } else { 1 };
                let key = if bit == 2 { 3 } else { 1 };
                if kind == "down" {
                    s.buttons |= bit;
                    s.queue.push(Input::Button(key));
                } else if s.buttons & bit != 0 {
                    s.buttons &= !bit;
                    s.queue.push(Input::Button(key + 1));
                }
            }
            "wheel" => s.queue.push(Input::Wheel(code.clamp(-10, 10) as i16)),
            "leave" => s.leave(),
            "blur" => s.cancel(),
            "keyDown" if (1..256).contains(&code) => {
                if !s.keys.contains(&code) {
                    s.keys.push(code);
                }
                s.queue.push(Input::Key(10, code));
            }
            "keyUp" if (1..256).contains(&code) => {
                s.keys.retain(|k| *k != code);
                s.queue.push(Input::Key(9, code));
            }
            "text" => {
                for c in v["text"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .filter(|c| !c.is_control())
                {
                    s.queue.push(Input::Char(c));
                }
            }
            _ => {}
        }
    });
}
