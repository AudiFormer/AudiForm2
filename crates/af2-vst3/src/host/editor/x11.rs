// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Plug-in windows on Linux, through X11 (on a Wayland desktop, through
//! XWayland): a top-level window of ours, a view window inside it that
//! the plug-in puts its own window in, and the strip along the bottom
//! with the power button, as on Windows. Written from the X protocol,
//! ICCCM and EWMH descriptions, on the `x11rb` crate's protocol bindings.
//!
//! One connection per host process, opened the first time a window is
//! asked for (or whether one can be is), and kept. Its events are read on
//! the main thread ([`pump`]); its file descriptor is among those the
//! main loop sleeps on ([`super::recv`]). The plug-ins open connections
//! of their own and put their windows inside ours by id.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use vst3::Steinberg::Linux::{
    FileDescriptor, IEventHandler, IRunLoop, IRunLoopTrait, ITimerHandler, TimerInterval,
};
use vst3::Steinberg::Vst::{IEditController, IEditControllerTrait};
use vst3::Steinberg::{
    kPlatformTypeX11EmbedWindowID, kResultOk, kResultTrue, tresult, IPlugFrame, IPlugFrameTrait,
    IPlugView, IPlugViewContentScaleSupport, IPlugViewContentScaleSupportTrait, IPlugViewTrait,
    ViewRect,
};
use vst3::{Class, ComPtr, ComWrapper};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Arc as XArc, AtomEnum, ChangeGCAux, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _,
    CreateGCAux, CreateWindowAux, EventMask, InputFocus, MapState, NotifyDetail, NotifyMode,
    PropMode, Rectangle, UnmapNotifyEvent, VisualClass, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::CURRENT_TIME;

use crate::host::com::{Edit, Edits};

/// Strip height at scale 1.
const STRIP: i32 = 22;

/// Colours, as on Windows.
const STRIP_BG: u32 = 0x18_1a20;
const ON: u32 = 0x40_c0f0;
const OFF: u32 = 0x80_8080;
const BRAND: u32 = 0xa0_a0a0;
/// Behind the plug-in's window until it draws.
const VIEW_BG: u32 = 0x10_1014;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        WM_STATE,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _NET_ACTIVE_WINDOW,
        _NET_WM_USER_TIME,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_NORMAL,
    }
}

/// The connection and what is read from the server once.
struct Display {
    conn: RustConnection,
    root: u32,
    atoms: Atoms,
    /// Shifts and widths of the red, green and blue bits of a pixel.
    rgb: [(u32, u32); 3],
    /// The screen's dots per inch as the desktop set them (`Xft.dpi`).
    dpi: Option<f64>,
    /// The server's "fixed" font: id, character width, ascent, descent.
    font: Option<(u32, i16, i16, i16)>,
    /// The keyboard: first key code, symbols per key, the symbols.
    keys: (u8, usize, Vec<u32>),
}

static DISPLAY: OnceLock<Result<Display, String>> = OnceLock::new();

/// Set when the display went away (its connection broke): nothing more
/// is read from it or waited on.
static LOST: AtomicBool = AtomicBool::new(false);

fn display() -> Result<&'static Display, String> {
    DISPLAY.get_or_init(connect).as_ref().map_err(Clone::clone)
}

/// The connection when one was opened already (never opens one).
fn opened() -> Option<&'static Display> {
    if LOST.load(Ordering::Relaxed) {
        return None;
    }
    DISPLAY.get().and_then(|d| d.as_ref().ok())
}

/// The connection broke (seen by the main loop's wait).
pub fn lost() {
    LOST.store(true, Ordering::Relaxed);
}

fn connect() -> Result<Display, String> {
    let name = std::env::var("DISPLAY").unwrap_or_default();
    if name.trim().is_empty() {
        return Err("Plug-in windows need an X11 display, and there is none (DISPLAY is not set; on Wayland, XWayland must be running). The plug-in's controls are in its effect window.".into());
    }
    let (conn, screen) = RustConnection::connect(None).map_err(|e| {
        format!("Plug-in windows need an X11 display, and {name} could not be reached ({e}). The plug-in's controls are in its effect window.")
    })?;
    let lost = |e: &dyn std::fmt::Display| format!("The X11 display stopped answering ({e}).");
    let s = conn
        .setup()
        .roots
        .get(screen)
        .ok_or("The X11 display has no such screen.")?
        .clone();
    let atoms = Atoms::new(&conn)
        .map_err(|e| lost(&e))?
        .reply()
        .map_err(|e| lost(&e))?;
    let mut rgb = [(16, 8), (8, 8), (0, 8)];
    if let Some(v) = s
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual_id == s.root_visual)
    {
        if v.class == VisualClass::TRUE_COLOR || v.class == VisualClass::DIRECT_COLOR {
            let f = |m: u32| (m.trailing_zeros(), m.count_ones());
            rgb = [f(v.red_mask), f(v.green_mask), f(v.blue_mask)];
        }
    }
    let dpi = conn
        .get_property(
            false,
            s.root,
            AtomEnum::RESOURCE_MANAGER,
            AtomEnum::STRING,
            0,
            1 << 16,
        )
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| xft_dpi(&String::from_utf8_lossy(&r.value)));
    let font = (|| {
        let id = conn.generate_id().ok()?;
        conn.open_font(id, b"fixed").ok()?.check().ok()?;
        let q = conn.query_font(id).ok()?.reply().ok()?;
        Some((
            id,
            q.max_bounds.character_width.max(1),
            q.font_ascent,
            q.font_descent,
        ))
    })();
    let (lo, hi) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let keys = conn
        .get_keyboard_mapping(lo, hi.saturating_sub(lo).saturating_add(1))
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| (lo, usize::from(r.keysyms_per_keycode), r.keysyms))
        .unwrap_or((lo, 0, Vec::new()));
    Ok(Display {
        conn,
        root: s.root,
        atoms,
        rgb,
        dpi,
        font,
        keys,
    })
}

/// `Xft.dpi` from the resource database text, when set.
pub fn xft_dpi(resources: &str) -> Option<f64> {
    resources.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.trim() == "Xft.dpi")
            .then(|| v.trim().parse::<f64>().ok())
            .flatten()
            .filter(|d| *d > 0.0)
    })
}

impl Display {
    fn pixel(&self, rgb: u32) -> u32 {
        let c = [(rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff];
        c.iter().zip(self.rgb).fold(0, |p, (&v, (shift, bits))| {
            let v = if bits >= 8 {
                v << (bits - 8)
            } else {
                v >> (8 - bits)
            };
            p | (v << shift)
        })
    }

    /// The symbol of key `code`, in column `col` (1: with Shift).
    fn keysym(&self, code: u8, col: usize) -> u32 {
        let (lo, per, syms) = &self.keys;
        if *per == 0 || code < *lo {
            return 0;
        }
        let i = usize::from(code - lo) * per;
        let s = syms.get(i + col).copied().unwrap_or(0);
        if s == 0 && col > 0 {
            syms.get(i).copied().unwrap_or(0)
        } else {
            s
        }
    }

    fn flush(&self) {
        let _ = self.conn.flush();
    }
}

/// Whether plug-in windows can open here: an X11 display answers.
pub fn available() -> bool {
    display().is_ok()
}

/// Why plug-in windows cannot open here, if they cannot.
pub fn check() -> Result<(), String> {
    display().map(|_| ())
}

/// The connection's file descriptor, once one is open.
pub fn fd() -> Option<i32> {
    opened().map(|d| d.conn.stream().as_raw_fd())
}

/// The scale plug-in windows open at: the desktop's `Xft.dpi` over 96
/// (XWayland under a scaled Wayland desktop sets it), else 1.
/// `AF2_PLUGIN_SCALE` overrides it, for testing.
pub fn planned_scale(_owner: u64) -> f64 {
    if let Some(s) = std::env::var("AF2_PLUGIN_SCALE")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
    {
        return s.clamp(0.5, 4.0);
    }
    display()
        .ok()
        .and_then(|d| d.dpi)
        .map_or(1.0, |dpi| (dpi / 96.0).clamp(0.5, 4.0))
}

/// The VST 3 key code (`VirtualKeyCodes`) of an X11 key symbol; 0 for a
/// key that is a plain character.
pub fn vst_key_code(sym: u32) -> i16 {
    use vst3::Steinberg::VirtualKeyCodes_::*;
    let c = match sym {
        0xff08 => KEY_BACK,
        0xff09 | 0xfe20 => KEY_TAB,
        0xff0b => KEY_CLEAR,
        0xff0d => KEY_RETURN,
        0xff8d => KEY_ENTER,
        0xff13 => KEY_PAUSE,
        0xff1b => KEY_ESCAPE,
        0x20 => KEY_SPACE,
        0xff55 => KEY_PAGEUP,
        0xff56 => KEY_PAGEDOWN,
        0xff57 => KEY_END,
        0xff50 => KEY_HOME,
        0xff51 => KEY_LEFT,
        0xff52 => KEY_UP,
        0xff53 => KEY_RIGHT,
        0xff54 => KEY_DOWN,
        0xff60 => KEY_SELECT,
        0xff61 => KEY_PRINT,
        0xff63 => KEY_INSERT,
        0xffff => KEY_DELETE,
        0xff6a => KEY_HELP,
        0xffb0..=0xffb9 => KEY_NUMPAD0.wrapping_add(sym - 0xffb0),
        0xffaa => KEY_MULTIPLY,
        0xffab => KEY_ADD,
        0xffac => KEY_SEPARATOR,
        0xffad => KEY_SUBTRACT,
        0xffae => KEY_DECIMAL,
        0xffaf => KEY_DIVIDE,
        0xffbe..=0xffc9 => KEY_F1.wrapping_add(sym - 0xffbe),
        0xff7f => KEY_NUMLOCK,
        0xff14 => KEY_SCROLL,
        0xffe1 | 0xffe2 => KEY_SHIFT,
        0xffe3 | 0xffe4 => KEY_CONTROL,
        0xffe9 | 0xffea => KEY_ALT,
        _ => 0,
    };
    c as i16
}

/// What a plug-in window needs from the plug-in's view: a VST3
/// `IPlugView`, a VST 2 editor or a CLAP plug-in's window.
pub trait View {
    /// The window's view area is now `w` by `h`.
    unsafe fn on_size(&self, w: i32, h: i32);
    /// A key on our own window; true when the plug-in took it.
    unsafe fn key(&self, down: bool, ch: u16, code: i16, mods: i16) -> bool;
    /// The window is going: the plug-in lets go of it.
    unsafe fn removed(&self);
    /// The nearest size to `w` by `h` the plug-in takes, for a window
    /// the user resizes.
    unsafe fn adjust(&self, w: i32, h: i32) -> (i32, i32) {
        (w, h)
    }
}

struct Vst3View(ComPtr<IPlugView>);

impl View for Vst3View {
    unsafe fn on_size(&self, w: i32, h: i32) {
        let mut r = ViewRect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        self.0.onSize(&mut r);
    }
    unsafe fn key(&self, down: bool, ch: u16, code: i16, mods: i16) -> bool {
        let r = if down {
            self.0.onKeyDown(ch, code, mods)
        } else {
            self.0.onKeyUp(ch, code, mods)
        };
        r == kResultTrue
    }
    unsafe fn removed(&self) {
        self.0.setFrame(std::ptr::null_mut());
        self.0.removed();
    }
    unsafe fn adjust(&self, w: i32, h: i32) -> (i32, i32) {
        let mut r = ViewRect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        if self.0.checkSizeConstraint(&mut r) == kResultTrue {
            let (w2, h2) = (r.right - r.left, r.bottom - r.top);
            if w2 > 0 && h2 > 0 {
                return (w2, h2);
            }
        }
        (w, h)
    }
}

struct State {
    view: Box<dyn View>,
    top: u32,
    /// Our view window, the plug-in's window's parent.
    child: u32,
    gc: u32,
    strip: i32,
    bypassed: Cell<bool>,
    resizable: bool,
    /// Follows the plug-in's own window when that changes size (VST 2 and
    /// CLAP windows the user cannot resize, as on Windows).
    follows: bool,
    edits: Edits,
    /// The view area's size as laid out.
    size: Cell<(i32, i32)>,
    /// View sizes the window was asked to take (for the plug-in), not
    /// handed back to it when the window reports them.
    asked: RefCell<Vec<(i32, i32)>>,
    mapped: Cell<bool>,
    /// Minimised, when known (None: read it again).
    iconic: Cell<Option<bool>>,
    /// The plug-in's window inside the view, its size, and whether it is
    /// showing.
    plugin: Cell<u32>,
    plugin_size: Cell<(i32, i32)>,
    plugin_mapped: Cell<bool>,
    /// The last key let go (code, time): X repeats a held key as a
    /// release and a press at the same time.
    released: Cell<(u8, u32)>,
}

thread_local! {
    /// Open windows by their top-level window, for the events.
    static WINDOWS: RefCell<HashMap<u32, Rc<State>>> = RefCell::new(HashMap::new());
}

fn find(win: u32) -> Option<Rc<State>> {
    WINDOWS.with(|w| {
        let w = w.borrow();
        w.get(&win)
            .or_else(|| w.values().find(|s| s.child == win || s.plugin.get() == win))
            .cloned()
    })
}

/// Test runs set `AF2_PLUGIN_NO_FOCUS` so windows they open do not take
/// the keyboard from whoever sits at the desktop.
fn no_focus() -> bool {
    std::env::var_os("AF2_PLUGIN_NO_FOCUS").is_some_and(|v| !v.is_empty())
}

/// WM_NORMAL_HINTS (ICCCM 4.1.2.3): the smallest size, and the largest
/// too for a window the user cannot resize.
fn set_size_hints(d: &Display, st: &State, w: i32, h: i32) {
    const P_MIN_SIZE: u32 = 16;
    const P_MAX_SIZE: u32 = 32;
    let mut v = [0u32; 18];
    if st.resizable {
        v[0] = P_MIN_SIZE;
        v[5] = 100;
        v[6] = (60 + st.strip) as u32;
    } else {
        v[0] = P_MIN_SIZE | P_MAX_SIZE;
        v[5] = w.max(1) as u32;
        v[6] = h.max(1) as u32;
        v[7] = v[5];
        v[8] = v[6];
    }
    let _ = d.conn.change_property32(
        PropMode::REPLACE,
        st.top,
        AtomEnum::WM_NORMAL_HINTS,
        AtomEnum::WM_SIZE_HINTS,
        &v,
    );
}

fn set_title(d: &Display, top: u32, title: &str) {
    let a = &d.atoms;
    for p in [u32::from(AtomEnum::WM_NAME), a._NET_WM_NAME] {
        let _ = d
            .conn
            .change_property8(PropMode::REPLACE, top, p, a.UTF8_STRING, title.as_bytes());
    }
}

/// Lays the view out at `w` by `h` (the window's own size follows from
/// the server).
fn lay_out(d: &Display, st: &State, w: i32, h: i32) {
    let (w, h) = (w.max(1), h.max(1));
    if st.size.get() == (w, h) {
        return;
    }
    st.size.set((w, h));
    let _ = d.conn.configure_window(
        st.child,
        &ConfigureWindowAux::new().width(w as u32).height(h as u32),
    );
    paint_strip(d, st, w, h + st.strip);
}

/// Asks for a view area of `w` by `h`: the window takes it (with the
/// strip), and the view at once.
fn ask(d: &Display, st: &State, w: i32, h: i32) {
    let (w, h) = (w.max(100), h.max(60));
    st.asked.borrow_mut().push((w, h));
    set_size_hints(d, st, w, h + st.strip);
    let _ = d.conn.configure_window(
        st.top,
        &ConfigureWindowAux::new()
            .width(w as u32)
            .height((h + st.strip) as u32),
    );
    lay_out(d, st, w, h);
}

fn paint_strip(d: &Display, st: &State, w: i32, h: i32) {
    let c = &d.conn;
    let top = h - st.strip;
    let fg = |rgb: u32| {
        let _ = c.change_gc(st.gc, &ChangeGCAux::new().foreground(d.pixel(rgb)));
    };
    fg(STRIP_BG);
    let _ = c.poly_fill_rectangle(
        st.top,
        st.gc,
        &[Rectangle {
            x: 0,
            y: top as i16,
            width: w.max(1) as u16,
            height: st.strip as u16,
        }],
    );
    let on = !st.bypassed.get();
    let color = if on { ON } else { OFF };
    let m = st.strip / 4;
    let _ = c.change_gc(
        st.gc,
        &ChangeGCAux::new()
            .foreground(d.pixel(color))
            .line_width((st.strip / 10).max(1) as u32),
    );
    let _ = c.poly_arc(
        st.top,
        st.gc,
        &[XArc {
            x: (m * 2) as i16,
            y: (top + m) as i16,
            width: (st.strip - m * 2).max(1) as u16,
            height: (st.strip - m * 2).max(1) as u16,
            angle1: 0,
            angle2: 360 * 64,
        }],
    );
    if let Some((_, cw, ascent, descent)) = d.font {
        let base = top + (st.strip + i32::from(ascent) - i32::from(descent)) / 2;
        let label: &[u8] = if on { b"On" } else { b"Bypassed" };
        let _ = c.image_text8(st.top, st.gc, (st.strip + m * 2) as i16, base as i16, label);
        fg(BRAND);
        let brand = b"AudiForm 2";
        let x = w - m * 2 - i32::from(cw) * brand.len() as i32;
        if x > st.strip * 5 {
            let _ = c.image_text8(st.top, st.gc, x as i16, base as i16, brand);
        }
    }
}

/// Puts the keyboard in the plug-in's window, as on Windows (a value box
/// it opens then hears the keys).
fn give_focus(d: &Display, st: &State) {
    let p = st.plugin.get();
    if p != 0 && st.plugin_mapped.get() && st.mapped.get() {
        let _ = d.conn.set_input_focus(InputFocus::PARENT, p, CURRENT_TIME);
    }
}

fn activate(d: &Display, top: u32) {
    if no_focus() {
        return;
    }
    // EWMH _NET_ACTIVE_WINDOW, from an application (source 1).
    let ev = ClientMessageEvent::new(32, top, d.atoms._NET_ACTIVE_WINDOW, [1, 0, 0, 0, 0]);
    let _ = d.conn.send_event(
        false,
        d.root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        ev,
    );
}

/// Whether the window manager has the window minimised (ICCCM WM_STATE
/// iconic, or EWMH hidden).
fn read_iconic(d: &Display, top: u32) -> bool {
    let a = &d.atoms;
    let wm = d
        .conn
        .get_property(false, top, a.WM_STATE, a.WM_STATE, 0, 1)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().and_then(|mut v| v.next()));
    if wm == Some(3) {
        return true;
    }
    d.conn
        .get_property(false, top, a._NET_WM_STATE, AtomEnum::ATOM, 0, 64)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| {
            r.value32()
                .map(|mut v| v.any(|x| x == a._NET_WM_STATE_HIDDEN))
        })
        .unwrap_or(false)
}

/// A plug-in's window came into the view (made there or moved in).
fn plugin_came(d: &Display, st: &State, win: u32, size: Option<(i32, i32)>) {
    st.plugin.set(win);
    let size = size.or_else(|| {
        let g = d.conn.get_geometry(win).ok()?.reply().ok()?;
        Some((i32::from(g.width), i32::from(g.height)))
    });
    if let Some(s) = size {
        st.plugin_size.set(s);
    }
    let mapped = d
        .conn
        .get_window_attributes(win)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|a| a.map_state != MapState::UNMAPPED);
    st.plugin_mapped.set(mapped);
}

/// Fits the window to the plug-in's own window when that changed size
/// by itself (see [`Window::follow_plugin`]).
fn follow(d: &Display, st: &State) -> bool {
    if !st.follows || st.plugin.get() == 0 || !st.plugin_mapped.get() {
        return false;
    }
    let (w, h) = st.plugin_size.get();
    if w < 50 || h < 30 || (w, h) == st.size.get() {
        return false;
    }
    ask(d, st, w, h);
    true
}

/// The top-level window changed size: the view follows, and the plug-in
/// hears of a size it did not ask for itself (the user resizing).
fn configured(d: &Display, st: &State, w: i32, h: i32) {
    let view = (w, (h - st.strip).max(1));
    {
        let mut asked = st.asked.borrow_mut();
        if let Some(i) = asked.iter().position(|&a| a == view) {
            asked.drain(..=i);
            if asked.is_empty() {
                drop(asked);
                lay_out(d, st, view.0, view.1);
            }
            return;
        }
        asked.clear();
    }
    if view == st.size.get() {
        return;
    }
    if !st.resizable {
        lay_out(d, st, view.0, view.1);
        return;
    }
    let (aw, ah) = unsafe { st.view.adjust(view.0, view.1) };
    if (aw, ah) != view {
        ask(d, st, aw, ah);
    } else {
        lay_out(d, st, aw, ah);
    }
    unsafe { st.view.on_size(aw, ah) };
}

/// A key that reached our own window (the plug-in's window, if any, did
/// not take it): Space (no Ctrl or Alt) plays or stops the app; others go
/// to the plug-in through its view (VST3 `onKeyDown` / `onKeyUp`).
fn key(d: &Display, st: &State, down: bool, code: u8, state: u16, time: u32) {
    const SHIFT: u16 = 1;
    const CONTROL: u16 = 4;
    const MOD1: u16 = 8;
    let repeat = down && st.released.get() == (code, time);
    if !down {
        st.released.set((code, time));
    }
    let shift = state & SHIFT != 0;
    let sym = d.keysym(code, usize::from(shift));
    if sym == 0x20 && state & (CONTROL | MOD1) == 0 {
        if down && !repeat {
            if let Ok(mut e) = st.edits.lock() {
                e.push(Edit::Space(shift));
            }
        }
        return;
    }
    let vcode = vst_key_code(sym);
    let ch = if vcode == 0 && ((0x20..=0x7e).contains(&sym) || (0xa0..=0xff).contains(&sym)) {
        sym as u16
    } else {
        0
    };
    if ch == 0 && vcode == 0 {
        return;
    }
    let mut mods = 0i16;
    if shift {
        mods |= 1;
    }
    if state & MOD1 != 0 {
        mods |= 2;
    }
    if state & CONTROL != 0 {
        // VST 3: kCommandKey is Ctrl outside macOS.
        mods |= 4;
    }
    unsafe { st.view.key(down, ch, vcode, mods) };
}

fn handle(d: &Display, ev: Event) {
    match ev {
        Event::ClientMessage(e) => {
            let Some(st) = find(e.window) else { return };
            let a = &d.atoms;
            if e.type_ == a.WM_PROTOCOLS
                && e.format == 32
                && e.data.as_data32()[0] == a.WM_DELETE_WINDOW
            {
                if let Ok(mut ed) = st.edits.lock() {
                    ed.push(Edit::EditorClosed);
                }
                // The host drops the window later, which destroys it.
                hide(d, &st);
            }
        }
        Event::ConfigureNotify(e) => {
            let Some(st) = find(e.event) else { return };
            let (w, h) = (i32::from(e.width), i32::from(e.height));
            if e.window == st.top {
                configured(d, &st, w, h);
            } else if e.event == st.child && e.window != st.child {
                if st.plugin.get() != e.window {
                    st.plugin.set(e.window);
                }
                st.plugin_size.set((w, h));
                follow(d, &st);
            }
        }
        Event::CreateNotify(e) => {
            if let Some(st) = find(e.parent).filter(|s| s.child == e.parent) {
                plugin_came(d, &st, e.window, Some((e.width.into(), e.height.into())));
            }
        }
        Event::ReparentNotify(e) => {
            if let Some(st) = find(e.event).filter(|s| s.child == e.event) {
                if e.parent == st.child {
                    plugin_came(d, &st, e.window, None);
                    follow(d, &st);
                } else if st.plugin.get() == e.window {
                    st.plugin.set(0);
                }
            }
        }
        Event::DestroyNotify(e) => {
            if let Some(st) = find(e.event).filter(|s| s.child == e.event) {
                if st.plugin.get() == e.window {
                    st.plugin.set(0);
                    st.plugin_mapped.set(false);
                }
            }
        }
        Event::MapNotify(e) => {
            let Some(st) = find(e.event) else { return };
            if e.window == st.top {
                st.mapped.set(true);
                st.iconic.set(None);
            } else if e.event == st.child && e.window != st.child {
                if st.plugin.get() != e.window {
                    plugin_came(d, &st, e.window, None);
                }
                st.plugin_mapped.set(true);
                follow(d, &st);
            }
        }
        Event::UnmapNotify(e) => {
            let Some(st) = find(e.event) else { return };
            if e.window == st.top {
                st.mapped.set(false);
            } else if e.event == st.child && e.window == st.plugin.get() {
                st.plugin_mapped.set(false);
            }
        }
        Event::PropertyNotify(e) => {
            let a = &d.atoms;
            if e.atom == a.WM_STATE || e.atom == a._NET_WM_STATE {
                if let Some(st) = find(e.window) {
                    st.iconic.set(None);
                }
            }
        }
        Event::Expose(e) => {
            if e.count == 0 {
                if let Some(st) = find(e.window).filter(|s| s.top == e.window) {
                    let (w, h) = st.size.get();
                    paint_strip(d, &st, w, h + st.strip);
                }
            }
        }
        Event::ButtonPress(e) => {
            let Some(st) = find(e.event).filter(|s| s.top == e.event) else {
                return;
            };
            let (x, y) = (i32::from(e.event_x), i32::from(e.event_y));
            let (w, h) = st.size.get();
            if e.detail == 1 && y >= h && x < st.strip * 5 {
                let b = !st.bypassed.get();
                st.bypassed.set(b);
                if let Ok(mut ed) = st.edits.lock() {
                    ed.push(Edit::Bypass(b));
                }
                paint_strip(d, &st, w, h + st.strip);
            }
        }
        Event::KeyPress(e) => {
            if let Some(st) = find(e.event) {
                key(d, &st, true, e.detail, u16::from(e.state), e.time);
            }
        }
        Event::KeyRelease(e) => {
            if let Some(st) = find(e.event) {
                key(d, &st, false, e.detail, u16::from(e.state), e.time);
            }
        }
        Event::FocusIn(e) => {
            if let Some(st) = find(e.event).filter(|s| s.top == e.event) {
                if e.mode == NotifyMode::NORMAL && e.detail != NotifyDetail::INFERIOR {
                    give_focus(d, &st);
                }
            }
        }
        // Errors from requests whose window went meanwhile (the plug-in
        // destroyed its own) are of no consequence.
        _ => {}
    }
}

/// Reads and handles the connection's events. Never waits.
pub fn pump() {
    let Some(d) = opened() else { return };
    loop {
        match d.conn.poll_for_event() {
            Ok(Some(ev)) => handle(d, ev),
            Ok(None) => break,
            Err(_) => {
                // The display went away (XWayland ended): windows are
                // gone with it; nothing more can be read.
                lost();
                return;
            }
        }
    }
    d.flush();
}

fn hide(d: &Display, st: &State) {
    let _ = d.conn.unmap_window(st.top);
    // ICCCM 4.1.4: withdrawn even when minimised.
    let ev = UnmapNotifyEvent {
        response_type: x11rb::protocol::xproto::UNMAP_NOTIFY_EVENT,
        sequence: 0,
        event: d.root,
        window: st.top,
        from_configure: false,
    };
    let _ = d.conn.send_event(
        false,
        d.root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        ev,
    );
    st.mapped.set(false);
    d.flush();
}

/// The plug-in's frame: it asks here to be resized, and finds the run
/// loop here (as well as on the host context).
struct Frame {
    state: Cell<*const State>,
}

impl Class for Frame {
    type Interfaces = (IPlugFrame, IRunLoop);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, size: *mut ViewRect) -> tresult {
        let st = self.state.get();
        if st.is_null() || size.is_null() {
            return kResultTrue;
        }
        let r = *size;
        if let Ok(d) = display() {
            ask(d, &*st, r.right - r.left, r.bottom - r.top);
            d.flush();
        }
        if !view.is_null() {
            let mut r = r;
            ((*(*view).vtbl).onSize)(view, &mut r);
        }
        kResultTrue
    }
}

impl IRunLoopTrait for Frame {
    unsafe fn registerEventHandler(
        &self,
        handler: *mut IEventHandler,
        fd: FileDescriptor,
    ) -> tresult {
        crate::host::runloop::register_event_handler(handler, fd)
    }

    unsafe fn unregisterEventHandler(&self, handler: *mut IEventHandler) -> tresult {
        crate::host::runloop::unregister_event_handler(handler)
    }

    unsafe fn registerTimer(
        &self,
        handler: *mut ITimerHandler,
        milliseconds: TimerInterval,
    ) -> tresult {
        crate::host::runloop::register_timer(handler, milliseconds)
    }

    unsafe fn unregisterTimer(&self, handler: *mut ITimerHandler) -> tresult {
        crate::host::runloop::unregister_timer(handler)
    }
}

/// An open plug-in window. Dropping it closes it.
pub struct Window {
    state: Rc<State>,
    _frame: Option<ComWrapper<Frame>>,
}

/// Makes the top-level and view windows (not yet shown) for a view area
/// of `w` by `h`.
#[allow(clippy::too_many_arguments)]
fn make(
    d: &Display,
    view: Box<dyn View>,
    (w, h): (i32, i32),
    strip: i32,
    resizable: bool,
    follows: bool,
    title: &str,
    owner: u64,
    bypassed: bool,
    edits: Edits,
) -> Result<Rc<State>, String> {
    let c = &d.conn;
    let failed = |e: &dyn std::fmt::Display| format!("The window could not be made ({e}).");
    let (w, h) = (w.max(100), h.max(60));
    let top = c.generate_id().map_err(|e| failed(&e))?;
    let child = c.generate_id().map_err(|e| failed(&e))?;
    let gc = c.generate_id().map_err(|e| failed(&e))?;
    c.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        top,
        d.root,
        0,
        0,
        w as u16,
        (h + strip) as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .background_pixel(d.pixel(STRIP_BG))
            .event_mask(
                EventMask::EXPOSURE
                    | EventMask::STRUCTURE_NOTIFY
                    | EventMask::BUTTON_PRESS
                    | EventMask::KEY_PRESS
                    | EventMask::KEY_RELEASE
                    | EventMask::FOCUS_CHANGE
                    | EventMask::PROPERTY_CHANGE,
            ),
    )
    .map_err(|e| failed(&e))?;
    let _ = c.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        child,
        top,
        0,
        0,
        w as u16,
        h as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .background_pixel(d.pixel(VIEW_BG))
            .event_mask(
                EventMask::SUBSTRUCTURE_NOTIFY | EventMask::KEY_PRESS | EventMask::KEY_RELEASE,
            ),
    );
    let mut gca = CreateGCAux::new()
        .foreground(d.pixel(ON))
        .background(d.pixel(STRIP_BG))
        .graphics_exposures(0);
    if let Some((font, ..)) = d.font {
        gca = gca.font(font);
    }
    let _ = c.create_gc(gc, top, &gca);
    let _ = c.map_window(child);
    let a = &d.atoms;
    set_title(d, top, title);
    let _ = c.change_property8(
        PropMode::REPLACE,
        top,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"audiform2\0audiform2\0",
    );
    let _ = c.change_property32(
        PropMode::REPLACE,
        top,
        a.WM_PROTOCOLS,
        AtomEnum::ATOM,
        &[a.WM_DELETE_WINDOW],
    );
    let _ = c.change_property32(
        PropMode::REPLACE,
        top,
        a._NET_WM_PID,
        AtomEnum::CARDINAL,
        &[std::process::id()],
    );
    if let Some(host) = hostname() {
        let _ = c.change_property8(
            PropMode::REPLACE,
            top,
            AtomEnum::WM_CLIENT_MACHINE,
            AtomEnum::STRING,
            host.as_bytes(),
        );
    }
    // WM_HINTS (ICCCM 4.1.2.4): takes the keyboard, opens normal.
    let _ = c.change_property32(
        PropMode::REPLACE,
        top,
        AtomEnum::WM_HINTS,
        AtomEnum::WM_HINTS,
        &[1 | 2, 1, 1, 0, 0, 0, 0, 0, 0],
    );
    let _ = c.change_property32(
        PropMode::REPLACE,
        top,
        a._NET_WM_WINDOW_TYPE,
        AtomEnum::ATOM,
        &[a._NET_WM_WINDOW_TYPE_NORMAL],
    );
    if no_focus() {
        // EWMH: a user time of 0 asks not to be given the keyboard.
        let _ = c.change_property32(
            PropMode::REPLACE,
            top,
            a._NET_WM_USER_TIME,
            AtomEnum::CARDINAL,
            &[0],
        );
    }
    // Above the app's window, when the app runs on X11 too and said
    // which window is its own.
    if let Ok(owner) = u32::try_from(owner) {
        let real = owner != 0
            && c.get_window_attributes(owner)
                .ok()
                .and_then(|k| k.reply().ok())
                .is_some();
        if real {
            let _ = c.change_property32(
                PropMode::REPLACE,
                top,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                &[owner],
            );
        }
    }
    let st = Rc::new(State {
        view,
        top,
        child,
        gc,
        strip,
        bypassed: Cell::new(bypassed),
        resizable,
        follows: follows && !resizable,
        edits,
        size: Cell::new((w, h)),
        asked: RefCell::new(Vec::new()),
        mapped: Cell::new(false),
        iconic: Cell::new(Some(false)),
        plugin: Cell::new(0),
        plugin_size: Cell::new((0, 0)),
        plugin_mapped: Cell::new(false),
        released: Cell::new((0, 0)),
    });
    set_size_hints(d, &st, w, h + strip);
    WINDOWS.with(|m| m.borrow_mut().insert(top, st.clone()));
    // The plug-in's connection must see our windows before it is handed
    // their ids.
    let _ = c.get_input_focus().map(|k| k.reply());
    Ok(st)
}

fn hostname() -> Option<String> {
    let mut b = [0u8; 256];
    // SAFETY: gethostname writes at most the length given.
    let r = unsafe { libc::gethostname(b.as_mut_ptr().cast(), b.len()) };
    if r != 0 {
        return None;
    }
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    Some(String::from_utf8_lossy(&b[..n]).into_owned()).filter(|s| !s.is_empty())
}

fn unmake(d: &Display, st: &State) {
    WINDOWS.with(|m| m.borrow_mut().remove(&st.top));
    let _ = d.conn.free_gc(st.gc);
    let _ = d.conn.destroy_window(st.top);
    d.flush();
}

/// Shows a window just made, and gives it the keyboard.
fn first_show(d: &Display, st: &State) {
    let _ = d.conn.map_window(st.top);
    st.mapped.set(true);
    activate(d, st.top);
    d.flush();
}

impl Window {
    pub fn open(
        controller: &ComPtr<IEditController>,
        title: &str,
        owner: u64,
        bypassed: bool,
        edits: Edits,
    ) -> Result<Window, String> {
        unsafe { Self::open_inner(controller, title, owner, bypassed, edits) }
    }

    unsafe fn open_inner(
        controller: &ComPtr<IEditController>,
        title: &str,
        owner: u64,
        bypassed: bool,
        edits: Edits,
    ) -> Result<Window, String> {
        let d = display()?;
        let raw = controller.createView(c"editor".as_ptr());
        let view =
            ComPtr::<IPlugView>::from_raw(raw).ok_or("This plug-in has no window of its own.")?;
        if view.isPlatformTypeSupported(kPlatformTypeX11EmbedWindowID) != kResultTrue {
            return Err("This plug-in's window does not work on Linux (X11).".into());
        }
        let scale = planned_scale(owner);
        if (scale - 1.0).abs() > 1e-3 {
            if let Some(s) = view.cast::<IPlugViewContentScaleSupport>() {
                s.setContentScaleFactor(scale as f32);
            }
        }
        let strip = (STRIP as f64 * scale).round() as i32;
        let resizable = view.canResize() == kResultTrue;
        let mut size = ViewRect {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        view.getSize(&mut size);
        let w = (size.right - size.left).max(100);
        let h = (size.bottom - size.top).max(60);
        let st = make(
            d,
            Box::new(Vst3View(view.clone())),
            (w, h),
            strip,
            resizable,
            false,
            title,
            owner,
            bypassed,
            edits,
        )?;
        let frame = ComWrapper::new(Frame {
            state: Cell::new(Rc::as_ptr(&st)),
        });
        if let Some(f) = frame.to_com_ptr::<IPlugFrame>() {
            view.setFrame(f.as_ptr());
        }
        let parent = st.child as usize as *mut std::ffi::c_void;
        if view.attached(parent, kPlatformTypeX11EmbedWindowID) != kResultOk {
            view.setFrame(std::ptr::null_mut());
            unmake(d, &st);
            return Err("The plug-in would not open its window.".into());
        }
        first_show(d, &st);
        Ok(Window {
            state: st,
            _frame: Some(frame),
        })
    }

    /// A window for a VST 2 or CLAP plug-in's window: `attach` is handed
    /// the view window's id to open the plug-in's window in, and returns
    /// its size, or None when it would not open.
    #[allow(clippy::too_many_arguments)]
    pub fn open_with(
        view: Box<dyn View>,
        size: (i32, i32),
        resizable: bool,
        title: &str,
        owner: u64,
        bypassed: bool,
        edits: Edits,
        attach: &mut dyn FnMut(u32) -> Option<(i32, i32)>,
    ) -> Result<Window, String> {
        let d = display()?;
        let strip = (STRIP as f64 * planned_scale(owner)).round() as i32;
        let (w, h) = (size.0.max(100), size.1.max(60));
        let st = make(
            d,
            view,
            (w, h),
            strip,
            resizable,
            true,
            title,
            owner,
            bypassed,
            edits,
        )?;
        let Some((w2, h2)) = attach(st.child) else {
            unmake(d, &st);
            return Err("The plug-in would not open its window.".into());
        };
        let window = Window {
            state: st,
            _frame: None,
        };
        if (w2, h2) != (w, h) && w2 > 0 && h2 > 0 {
            window.resize(w2, h2);
        }
        // Some size their own window on opening without saying.
        let inside = d
            .conn
            .query_tree(window.state.child)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|t| t.children.last().copied());
        if let Some(p) = inside {
            plugin_came(d, &window.state, p, None);
        }
        window.follow_plugin();
        first_show(d, &window.state);
        Ok(window)
    }

    /// The plug-in asked for a view of `w` by `h`.
    pub fn resize(&self, w: i32, h: i32) {
        if let Ok(d) = display() {
            ask(d, &self.state, w, h);
            d.flush();
        }
    }

    /// Fits the window to the plug-in's own window inside it, when the
    /// plug-in sized that itself without asking. For windows the user
    /// cannot resize. True when it changed.
    pub fn follow_plugin(&self) -> bool {
        let Some(d) = opened() else { return false };
        let changed = follow(d, &self.state);
        if changed {
            d.flush();
        }
        changed
    }

    /// Whether the window is showing (not hidden or minimised).
    pub fn visible(&self) -> bool {
        let st = &self.state;
        if !st.mapped.get() {
            return false;
        }
        let iconic = match st.iconic.get() {
            Some(i) => i,
            None => {
                let i = opened().is_some_and(|d| read_iconic(d, st.top));
                st.iconic.set(Some(i));
                i
            }
        };
        !iconic
    }

    pub fn set_bypassed(&self, b: bool) {
        let st = &self.state;
        st.bypassed.set(b);
        if let Some(d) = opened() {
            let (w, h) = st.size.get();
            paint_strip(d, st, w, h + st.strip);
            d.flush();
        }
    }

    pub fn hide(&self) {
        if let Some(d) = opened() {
            hide(d, &self.state);
        }
    }

    /// A new title (the track or slot may have been renamed since).
    pub fn set_title(&self, title: &str) {
        if let Some(d) = opened() {
            set_title(d, self.state.top, title);
            d.flush();
        }
    }

    pub fn show(&self) {
        if let Some(d) = opened() {
            let st = &self.state;
            // Mapping brings a minimised window back too (ICCCM 4.1.4).
            let _ = d.conn.map_window(st.top);
            st.mapped.set(true);
            st.iconic.set(None);
            activate(d, st.top);
            d.flush();
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { self.state.view.removed() };
        if let Some(d) = opened() {
            unmake(d, &self.state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xft_dpi_is_read_from_the_resources() {
        let r = "Xcursor.size:\t24\nXft.antialias:\t1\nXft.dpi:\t120\nXft.hinting:\t1\n";
        assert_eq!(xft_dpi(r), Some(120.0));
        assert_eq!(xft_dpi("Xft.antialias: 1\n"), None);
        assert_eq!(xft_dpi("Xft.dpi: nonsense\n"), None);
    }

    #[test]
    fn key_symbols_follow_the_vst3_table() {
        use vst3::Steinberg::VirtualKeyCodes_::*;
        assert_eq!(vst_key_code(0xff08), KEY_BACK as i16);
        assert_eq!(vst_key_code(0xff0d), KEY_RETURN as i16);
        assert_eq!(vst_key_code(0xff55), KEY_PAGEUP as i16);
        assert_eq!(vst_key_code(0xffff), KEY_DELETE as i16);
        assert_eq!(vst_key_code(0xffb5), KEY_NUMPAD5 as i16);
        assert_eq!(vst_key_code(0xffc9), KEY_F12 as i16);
        assert_eq!(vst_key_code(0xffe9), KEY_ALT as i16);
        // Letters and digits are characters, not codes.
        assert_eq!(vst_key_code(u32::from(b'a')), 0);
        assert_eq!(vst_key_code(u32::from(b'7')), 0);
    }
}
