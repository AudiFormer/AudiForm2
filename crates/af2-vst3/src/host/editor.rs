// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Plug-in windows (Windows): a top-level window owned by the app's main
//! window, the plug-in's view in a child window, and a strip along the
//! bottom with a power button.

/// Whether a window on a screen at `dpi` is made DPI aware. At whole 25%
/// steps (100, 125, 150 ...) it is not: Windows stretches it, so a plug-in
/// that does not scale itself still shows whole. In between (115%) it is,
/// and the plug-in is told the scale, since a stretched window there drew
/// some plug-ins small in a corner. `AF2_PLUGIN_DPI=aware` or `=stretch`
/// overrides this, for testing.
pub fn scale_aware(dpi: u32, override_: Option<&str>) -> bool {
    match override_.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("aware") => return true,
        Some(v) if v.eq_ignore_ascii_case("stretch") => return false,
        _ => {}
    }
    let percent = (dpi * 100 + 48) / 96;
    !percent.is_multiple_of(25)
}

#[cfg(windows)]
pub use win::{planned_scale, pump_messages, View, Window};

/// The VST 3 key code (`VirtualKeyCodes`) of a Windows virtual key; 0 for
/// a key that is a plain character.
pub fn vst_key_code(vk: u16) -> i16 {
    use vst3::Steinberg::VirtualKeyCodes_::*;
    let c = match vk {
        0x08 => KEY_BACK,
        0x09 => KEY_TAB,
        0x0C => KEY_CLEAR,
        0x0D => KEY_RETURN,
        0x13 => KEY_PAUSE,
        0x1B => KEY_ESCAPE,
        0x20 => KEY_SPACE,
        0x21 => KEY_PAGEUP,
        0x22 => KEY_PAGEDOWN,
        0x23 => KEY_END,
        0x24 => KEY_HOME,
        0x25 => KEY_LEFT,
        0x26 => KEY_UP,
        0x27 => KEY_RIGHT,
        0x28 => KEY_DOWN,
        0x29 => KEY_SELECT,
        0x2A => KEY_PRINT,
        0x2C => KEY_SNAPSHOT,
        0x2D => KEY_INSERT,
        0x2E => KEY_DELETE,
        0x2F => KEY_HELP,
        0x60..=0x69 => KEY_NUMPAD0.wrapping_add((vk - 0x60).into()),
        0x6A => KEY_MULTIPLY,
        0x6B => KEY_ADD,
        0x6C => KEY_SEPARATOR,
        0x6D => KEY_SUBTRACT,
        0x6E => KEY_DECIMAL,
        0x6F => KEY_DIVIDE,
        0x70..=0x7B => KEY_F1.wrapping_add((vk - 0x70).into()),
        0x90 => KEY_NUMLOCK,
        0x91 => KEY_SCROLL,
        0x10 => KEY_SHIFT,
        0x11 => KEY_CONTROL,
        0x12 => KEY_ALT,
        _ => 0,
    };
    c as i16
}

#[cfg(not(windows))]
pub struct Window;

/// Plug-in windows open on Windows for now; elsewhere the host has none,
/// and what it would tell one goes nowhere.
#[cfg(not(windows))]
#[allow(dead_code)]
impl Window {
    pub fn set_readout(&self, _text: &str) {}
    pub fn tick(&self) {}
    pub fn set_presets(
        &self,
        _kind: crate::presets::Kind,
        _folder: Option<std::path::PathBuf>,
        _current: Option<&std::path::Path>,
    ) {
    }
    pub fn set_preset(&self, _current: Option<&std::path::Path>) {}
    pub fn alert(&self, _text: &str) {}
    pub fn set_bypassed(&self, _b: bool) {}
    pub fn set_keys(&self, _keys: u8) {}
    pub fn set_title(&self, _title: &str) {}
    pub fn show(&self) {}
    pub fn hide(&self) {}
}

#[cfg(not(windows))]
pub fn pump_messages() {}

#[cfg(windows)]
mod win {
    use std::cell::Cell;

    use vst3::Steinberg::Vst::{IEditController, IEditControllerTrait};
    use vst3::Steinberg::{
        kResultOk, kResultTrue, tresult, IPlugFrame, IPlugFrameTrait, IPlugView,
        IPlugViewContentScaleSupport, IPlugViewContentScaleSupportTrait, IPlugViewTrait, ViewRect,
    };
    use vst3::{Class, ComPtr, ComWrapper};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow,
        GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
        MDT_EFFECTIVE_DPI,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use crate::host::com::{Edit, Edits};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    const TOP_CLASS: &str = "AudiForm2PluginWindow";
    const VIEW_CLASS: &str = "AudiForm2PluginView";

    /// Strip height at 96 DPI.
    const STRIP: i32 = 30;

    /// Colours (0x00BBGGRR).
    const AMBER: u32 = 0x0040_b0f0;
    const INK: u32 = 0x00e8_e4e0;
    const DIM: u32 = 0x0090_8a86;
    const CHIP: u32 = 0x0024_2120;
    const CHIP_HOT: u32 = 0x0032_2e2c;
    const EDGE: u32 = 0x0048_4340;

    /// The window's presets: whose (and in which files), where new ones
    /// go, the one on.
    struct Presets {
        kind: crate::presets::Kind,
        folder: Option<std::path::PathBuf>,
        current: Option<std::path::PathBuf>,
    }

    /// The parts of the bar, by where they sit.
    #[derive(Clone, Copy, PartialEq)]
    enum Part {
        None,
        Power,
        Apply,
        AddToRack,
        Prev,
        Field,
        Next,
        Save,
    }

    /// What a plug-in window needs from the plug-in's view: a VST3
    /// `IPlugView`, or a VST 2 plug-in's editor.
    pub trait View {
        /// The window's view area is now `w` by `h`.
        unsafe fn on_size(&self, w: i32, h: i32);
        /// A key on our own window; true when the plug-in took it.
        unsafe fn key(&self, down: bool, ch: u16, code: i16, mods: i16) -> bool;
        /// The window is going: the plug-in lets go of it.
        unsafe fn removed(&self);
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
    }

    struct State {
        view: Box<dyn View>,
        child: HWND,
        strip: i32,
        bypassed: Cell<bool>,
        /// The keys for the open file: none, Apply, and Add to Rack.
        keys: Cell<u8>,
        resizable: bool,
        edits: Edits,
        /// Set while the window follows the plug-in's own resize, so the
        /// size change is not handed back to it.
        following: Cell<bool>,
        /// The plug-in's window that had the keyboard when ours was last
        /// switched away from (a value box being typed in), given it back.
        last_focus: Cell<HWND>,
        /// The control last turned and its value ("Input: +3.0 dB"),
        /// shown in the strip until a moment after it stops moving.
        readout: std::cell::RefCell<String>,
        readout_at: Cell<Option<std::time::Instant>>,
        /// Presets on the bar.
        presets: std::cell::RefCell<Option<Presets>>,
        /// The part of the bar under the mouse.
        hover: Cell<Part>,
    }

    /// The plug-in's frame: it asks here to be resized.
    struct Frame {
        top: Cell<HWND>,
        strip: Cell<i32>,
        state: Cell<*const State>,
    }

    impl Class for Frame {
        type Interfaces = (IPlugFrame,);
    }

    impl IPlugFrameTrait for Frame {
        unsafe fn resizeView(&self, view: *mut IPlugView, size: *mut ViewRect) -> tresult {
            let top = self.top.get();
            if top.is_null() || size.is_null() {
                return kResultTrue;
            }
            let r = *size;
            let st = self.state.get();
            if !st.is_null() {
                (*st).following.set(true);
            }
            fit_top(top, r.right - r.left, r.bottom - r.top + self.strip.get());
            if !view.is_null() {
                let mut r = r;
                ((*(*view).vtbl).onSize)(view, &mut r);
            }
            if !st.is_null() {
                (*st).following.set(false);
                fit_child(top, &*st);
            }
            kResultTrue
        }
    }

    /// Runs `f` in window `hwnd`'s DPI awareness, so sizes given in its
    /// units (pixels for an aware window, 96-DPI units for a stretched
    /// one) mean the same to Windows. The host's own thread is unaware;
    /// without this an aware window resized from it came out scaled.
    unsafe fn in_dpi_of<T>(hwnd: HWND, f: impl FnOnce() -> T) -> T {
        let old = SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd));
        let r = f();
        if !old.is_null() {
            SetThreadDpiAwarenessContext(old);
        }
        r
    }

    unsafe fn fit_top(top: HWND, w: i32, h: i32) {
        in_dpi_of(top, || fit_top_now(top, w, h));
    }

    unsafe fn fit_top_now(top: HWND, w: i32, h: i32) {
        let style = GetWindowLongW(top, GWL_STYLE) as u32;
        let ex = GetWindowLongW(top, GWL_EXSTYLE) as u32;
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: w.max(100),
            bottom: h.max(60),
        };
        AdjustWindowRectExForDpi(&mut rc, style, 0, ex, GetDpiForWindow(top));
        SetWindowPos(
            top,
            std::ptr::null_mut(),
            0,
            0,
            rc.right - rc.left,
            rc.bottom - rc.top,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    unsafe fn fit_child(top: HWND, st: &State) {
        in_dpi_of(top, || fit_child_now(top, st));
    }

    unsafe fn fit_child_now(top: HWND, st: &State) {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(top, &mut rc);
        let w = rc.right - rc.left;
        let h = (rc.bottom - rc.top - st.strip).max(1);
        MoveWindow(st.child, 0, 0, w, h, 1);
        InvalidateRect(top, std::ptr::null(), 0);
    }

    fn register() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            let inst = GetModuleHandleW(std::ptr::null());
            let top = wide(TOP_CLASS);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(top_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: inst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: top.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            RegisterClassExW(&wc);
            let view = wide(VIEW_CLASS);
            let wc = WNDCLASSEXW {
                lpfnWndProc: Some(view_proc),
                lpszClassName: view.as_ptr(),
                style: 0,
                ..wc
            };
            RegisterClassExW(&wc);
        });
    }

    unsafe fn state_of(hwnd: HWND) -> Option<&'static State> {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        p.as_ref()
    }

    /// The plug-in's own window inside ours (the view's first child), or
    /// the view itself before the plug-in made one.
    unsafe fn plugin_hwnd(st: &State) -> HWND {
        let c = GetWindow(st.child, GW_CHILD);
        if c.is_null() {
            st.child
        } else {
            c
        }
    }

    /// Puts the keyboard in the plug-in's window: where it last was (a
    /// value box being typed in), else the plug-in's main window. Without
    /// this the keyboard stays on our frame window, and a value box the
    /// plug-in opens on a double-click never hears the keys.
    unsafe fn give_focus(top: HWND, st: &State) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        let now = GetFocus();
        if !now.is_null() && now != top && now != st.child && IsChild(top, now) != 0 {
            return;
        }
        let last = st.last_focus.get();
        let to = if !last.is_null() && IsWindow(last) != 0 && IsChild(top, last) != 0 {
            last
        } else {
            plugin_hwnd(st)
        };
        SetFocus(to);
    }

    unsafe extern "system" fn view_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            // The keyboard goes on to the plug-in's window.
            WM_SETFOCUS => {
                let c = GetWindow(hwnd, GW_CHILD);
                if !c.is_null() {
                    windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(c);
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    unsafe extern "system" fn top_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_ACTIVATE => {
                if let Some(st) = state_of(hwnd) {
                    if (wp & 0xffff) as u32 == WA_INACTIVE {
                        let f = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus();
                        if !f.is_null() && IsChild(hwnd, f) != 0 {
                            st.last_focus.set(f);
                        }
                    } else if IsIconic(hwnd) == 0 {
                        give_focus(hwnd, st);
                        return 0;
                    }
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_SETFOCUS => {
                if let Some(st) = state_of(hwnd) {
                    give_focus(hwnd, st);
                }
                0
            }
            WM_CLOSE => {
                if let Some(st) = state_of(hwnd) {
                    if let Ok(mut e) = st.edits.lock() {
                        e.push(Edit::EditorClosed);
                    }
                }
                // The host drops the window, which destroys it.
                ShowWindow(hwnd, SW_HIDE);
                0
            }
            WM_ERASEBKGND => 1,
            WM_SIZE => {
                if let Some(st) = state_of(hwnd) {
                    fit_child(hwnd, st);
                    if st.resizable && !st.following.get() {
                        let mut rc: RECT = std::mem::zeroed();
                        GetClientRect(st.child, &mut rc);
                        st.view.on_size(rc.right, rc.bottom);
                    }
                }
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                if let Some(st) = state_of(hwnd) {
                    paint_strip(hwnd, dc, st);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_LBUTTONDOWN => {
                if let Some(st) = state_of(hwnd) {
                    let x = (lp & 0xffff) as i16 as i32;
                    let y = ((lp >> 16) & 0xffff) as i16 as i32;
                    let bar = layout(hwnd, st);
                    match bar.hit(x, y) {
                        Part::Power => {
                            let b = !st.bypassed.get();
                            st.bypassed.set(b);
                            push(st, Edit::Bypass(b));
                            InvalidateRect(hwnd, std::ptr::null(), 0);
                        }
                        Part::Apply => push(st, Edit::Key(false)),
                        Part::AddToRack => push(st, Edit::Key(true)),
                        Part::Prev => step_preset(st, -1),
                        Part::Next => step_preset(st, 1),
                        Part::Field => preset_menu(hwnd, st, &bar.field),
                        Part::Save => save_preset(hwnd, st, false),
                        Part::None => {}
                    }
                }
                0
            }
            WM_MOUSEMOVE => {
                if let Some(st) = state_of(hwnd) {
                    let x = (lp & 0xffff) as i16 as i32;
                    let y = ((lp >> 16) & 0xffff) as i16 as i32;
                    let part = layout(hwnd, st).hit(x, y);
                    if part != st.hover.get() {
                        st.hover.set(part);
                        redraw_bar(hwnd, st);
                    }
                    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
                    };
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut t);
                }
                0
            }
            MOUSE_LEFT => {
                if let Some(st) = state_of(hwnd) {
                    if st.hover.get() != Part::None {
                        st.hover.set(Part::None);
                        redraw_bar(hwnd, st);
                    }
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    /// Where each part of the bar sits, for a window this wide.
    struct Bar {
        strip: RECT,
        power: RECT,
        apply: Option<RECT>,
        add: Option<RECT>,
        /// Too narrow for the long words.
        tight: bool,
        prev: RECT,
        field: RECT,
        next: RECT,
        save: RECT,
        mid: RECT,
        brand: Option<RECT>,
        presets: bool,
    }

    impl Bar {
        fn hit(&self, x: i32, y: i32) -> Part {
            let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
            if y < self.strip.top {
                return Part::None;
            }
            if inside(&self.power) {
                return Part::Power;
            }
            if self.apply.as_ref().is_some_and(inside) {
                return Part::Apply;
            }
            if self.add.as_ref().is_some_and(inside) {
                return Part::AddToRack;
            }
            if !self.presets {
                return Part::None;
            }
            for (r, p) in [
                (&self.prev, Part::Prev),
                (&self.field, Part::Field),
                (&self.next, Part::Next),
                (&self.save, Part::Save),
            ] {
                if inside(r) {
                    return p;
                }
            }
            Part::None
        }
    }

    unsafe fn layout(hwnd: HWND, st: &State) -> Bar {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let u = st.strip;
        let strip = RECT {
            left: 0,
            top: rc.bottom - u,
            right: rc.right,
            bottom: rc.bottom,
        };
        let pad = (u / 6).max(2);
        let (y0, y1) = (strip.top + pad + 1, strip.bottom - pad);
        let chip = |l: i32, w: i32| RECT {
            left: l,
            top: y0,
            right: l + w,
            bottom: y1,
        };
        let presets = st.presets.borrow().is_some();
        let w = rc.right;
        // Apply and Add to Rack sit by the power; in a narrow window the
        // words get shorter so that the presets keep their place.
        let keys = st.keys.get();
        let tight = keys > 0 && w < u * 21;
        let power = chip(pad * 2, if tight { u * 5 / 4 } else { u * 7 / 2 });
        let apply = (keys > 0).then(|| chip(power.right + pad, u * 2));
        let add = apply
            .filter(|_| keys > 1)
            .map(|a| chip(a.right + pad, if tight { u * 5 / 2 } else { u * 7 / 2 }));
        let from = add.or(apply).unwrap_or(power).right;
        let brand = (w > u * 22).then(|| RECT {
            left: w - pad * 2 - u * 4,
            top: y0,
            right: w - pad * 2,
            bottom: y1,
        });
        let (prev, field, next, save, after) = if presets {
            let prev = chip(from + if tight { pad } else { u / 2 }, u);
            let room = w - prev.right - u * 6;
            let fw = if tight {
                (w - prev.right - u * 7 / 2).clamp(u * 2, u * 9)
            } else {
                (room * 2 / 5).clamp(u * 4, u * 9)
            };
            let field = chip(prev.right + 2, fw);
            let next = chip(field.right + 2, u);
            let save = chip(next.right + pad * 2, u * 2);
            (prev, field, next, save, save.right)
        } else {
            let none = chip(from, 0);
            (none, none, none, none, from)
        };
        let mid = RECT {
            left: after + pad * 2,
            top: y0,
            right: brand.map_or(w - pad * 2, |b| b.left - pad * 2),
            bottom: y1,
        };
        Bar {
            strip,
            power,
            apply,
            add,
            tight,
            prev,
            field,
            next,
            save,
            mid,
            brand,
            presets,
        }
    }

    unsafe fn redraw_bar(hwnd: HWND, st: &State) {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        rc.top = rc.bottom - st.strip;
        InvalidateRect(hwnd, &rc, 0);
    }

    fn blend(a: u32, b: u32, t: f32) -> u32 {
        let ch = |s: u32| {
            let x = ((a >> s) & 0xff) as f32;
            let y = ((b >> s) & 0xff) as f32;
            ((x + (y - x) * t).round() as u32) << s
        };
        ch(0) | ch(8) | ch(16)
    }

    unsafe fn fill(dc: HDC, r: &RECT, col: u32) {
        let b = CreateSolidBrush(col);
        FillRect(dc, r, b);
        DeleteObject(b);
    }

    /// A rounded chip: `face` inside an `edge` line.
    unsafe fn chip(dc: HDC, r: &RECT, face: u32, edge: u32, round: i32) {
        let pen = CreatePen(PS_SOLID, 1, edge);
        let brush = CreateSolidBrush(face);
        let op = SelectObject(dc, pen);
        let ob = SelectObject(dc, brush);
        RoundRect(dc, r.left, r.top, r.right, r.bottom, round, round);
        SelectObject(dc, op);
        SelectObject(dc, ob);
        DeleteObject(pen);
        DeleteObject(brush);
    }

    unsafe fn text(dc: HDC, r: &RECT, s: &str, col: u32, flags: u32) {
        SetTextColor(dc, col);
        let mut t = wide(s);
        let mut r = *r;
        DrawTextW(dc, t.as_mut_ptr(), -1, &mut r, flags | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    }

    /// A small filled triangle pointing left (-1), right (1) or down (0).
    unsafe fn arrow(dc: HDC, cx: i32, cy: i32, s: i32, dir: i32, col: u32) {
        let pts = match dir {
            -1 => [
                POINT { x: cx + s / 2, y: cy - s },
                POINT { x: cx + s / 2, y: cy + s },
                POINT { x: cx - s / 2 - 1, y: cy },
            ],
            1 => [
                POINT { x: cx - s / 2, y: cy - s },
                POINT { x: cx - s / 2, y: cy + s },
                POINT { x: cx + s / 2 + 1, y: cy },
            ],
            _ => [
                POINT { x: cx - s, y: cy - s / 2 },
                POINT { x: cx + s, y: cy - s / 2 },
                POINT { x: cx, y: cy + s / 2 + 1 },
            ],
        };
        let pen = CreatePen(PS_SOLID, 1, col);
        let brush = CreateSolidBrush(col);
        let op = SelectObject(dc, pen);
        let ob = SelectObject(dc, brush);
        Polygon(dc, pts.as_ptr(), 3);
        SelectObject(dc, op);
        SelectObject(dc, ob);
        DeleteObject(pen);
        DeleteObject(brush);
    }

    /// The preset's name as shown: the file's name without its extension.
    fn preset_name(p: &std::path::Path) -> String {
        p.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    unsafe fn paint_strip(hwnd: HWND, dc: HDC, st: &State) {
        let bar = layout(hwnd, st);
        let r = bar.strip;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return;
        }
        // Drawn off screen, then copied in: no flicker while it changes.
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, w, h);
        let old_bmp = SelectObject(mem, bmp);
        SetViewportOrgEx(mem, 0, -r.top, std::ptr::null_mut());
        // A brushed dark panel, lighter at the top, with a lit edge.
        for y in 0..h {
            let t = y as f32 / h.max(1) as f32;
            let row = RECT {
                left: 0,
                top: r.top + y,
                right: r.right,
                bottom: r.top + y + 1,
            };
            fill(mem, &row, blend(0x0030_2b28, 0x0017_1514, t));
        }
        fill(
            mem,
            &RECT {
                bottom: r.top + 1,
                ..r
            },
            0x0008_0706,
        );
        fill(
            mem,
            &RECT {
                top: r.top + 1,
                bottom: r.top + 2,
                ..r
            },
            0x0042_3c38,
        );
        let font_h = -(st.strip * 15 / 32).max(9);
        let face = wide("Segoe UI");
        let font = CreateFontW(
            font_h,
            0,
            0,
            0,
            500,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            face.as_ptr(),
        );
        let old_font = SelectObject(mem, font);
        SetBkMode(mem, TRANSPARENT as _);
        let hover = st.hover.get();
        let round = (st.strip / 3).max(4);
        let face_of = |p: Part| if hover == p { CHIP_HOT } else { CHIP };
        // Power: a lamp and its word.
        let on = !st.bypassed.get();
        let pw = bar.power;
        chip(mem, &pw, face_of(Part::Power), if on { blend(EDGE, AMBER, 0.45) } else { EDGE }, round);
        let d = (pw.bottom - pw.top) * 2 / 5;
        let lx = pw.left + (pw.bottom - pw.top) / 2;
        let ly = (pw.top + pw.bottom) / 2;
        if on {
            // The lamp's glow, then the lamp.
            let glow = CreateSolidBrush(blend(CHIP, AMBER, 0.35));
            let pen = CreatePen(PS_NULL, 0, 0);
            let ob = SelectObject(mem, glow);
            let op = SelectObject(mem, pen);
            Ellipse(mem, lx - d / 2 - 2, ly - d / 2 - 2, lx + d / 2 + 3, ly + d / 2 + 3);
            SelectObject(mem, ob);
            DeleteObject(glow);
            let lamp = CreateSolidBrush(AMBER);
            let ob = SelectObject(mem, lamp);
            Ellipse(mem, lx - d / 2, ly - d / 2, lx + d / 2 + 1, ly + d / 2 + 1);
            SelectObject(mem, ob);
            SelectObject(mem, op);
            DeleteObject(lamp);
            DeleteObject(pen);
        } else {
            let lamp = CreateSolidBrush(0x0050_4a46);
            let pen = CreatePen(PS_NULL, 0, 0);
            let ob = SelectObject(mem, lamp);
            let op = SelectObject(mem, pen);
            Ellipse(mem, lx - d / 2, ly - d / 2, lx + d / 2 + 1, ly + d / 2 + 1);
            SelectObject(mem, ob);
            SelectObject(mem, op);
            DeleteObject(lamp);
            DeleteObject(pen);
        }
        if !bar.tight {
            text(
                mem,
                &RECT {
                    left: lx + d,
                    ..pw
                },
                if on { "On" } else { "Bypassed" },
                if on { INK } else { DIM },
                DT_LEFT,
            );
        }
        // Apply, lit: what puts the sound in the file. Add to Rack beside it.
        if let Some(r) = bar.apply {
            let lit = if hover == Part::Apply { 0.9 } else { 0.75 };
            chip(mem, &r, blend(CHIP, AMBER, lit), AMBER, round);
            text(mem, &r, "Apply", 0x0010_0c0a, DT_CENTER);
        }
        if let Some(r) = bar.add {
            chip(mem, &r, face_of(Part::AddToRack), EDGE, round);
            let words = if bar.tight { "To Rack" } else { "Add to Rack" };
            text(mem, &r, words, if hover == Part::AddToRack { AMBER } else { INK }, DT_CENTER);
        }
        // Presets: back, the name (a menu), forward, save.
        if let Some(ps) = st.presets.borrow().as_ref() {
            let a = (st.strip / 7).max(3);
            for (rr, part, dir) in [(bar.prev, Part::Prev, -1), (bar.next, Part::Next, 1)] {
                chip(mem, &rr, face_of(part), EDGE, round);
                arrow(
                    mem,
                    (rr.left + rr.right) / 2,
                    (rr.top + rr.bottom) / 2,
                    a,
                    dir,
                    if hover == part { AMBER } else { INK },
                );
            }
            let f = bar.field;
            chip(mem, &f, if hover == Part::Field { CHIP_HOT } else { 0x0012_1110 }, EDGE, round);
            let (name, col) = match &ps.current {
                Some(p) => (preset_name(p), INK),
                None => ("No preset".to_string(), DIM),
            };
            let tr = RECT {
                left: f.left + st.strip / 3,
                right: f.right - st.strip * 2 / 3,
                ..f
            };
            text(mem, &tr, &name, col, DT_LEFT | DT_END_ELLIPSIS);
            arrow(
                mem,
                f.right - st.strip / 3,
                (f.top + f.bottom) / 2,
                a,
                0,
                if hover == Part::Field { AMBER } else { DIM },
            );
            let sv = bar.save;
            chip(mem, &sv, face_of(Part::Save), EDGE, round);
            text(
                mem,
                &sv,
                "Save",
                if hover == Part::Save { AMBER } else { INK },
                DT_CENTER,
            );
        }
        // The control being turned, in the space left.
        let shown = st.readout.borrow();
        if !shown.is_empty() && bar.mid.right - bar.mid.left > st.strip * 2 {
            text(mem, &bar.mid, &shown, 0x00ff_ffff, DT_CENTER | DT_END_ELLIPSIS);
        }
        drop(shown);
        if let Some(b) = bar.brand {
            text(mem, &b, "AudiForm 2", 0x0070_6a66, DT_RIGHT);
        }
        SelectObject(mem, old_font);
        DeleteObject(font);
        SetViewportOrgEx(mem, 0, 0, std::ptr::null_mut());
        BitBlt(dc, r.left, r.top, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem);
    }

    /// Every preset of the window's plug-in, and the index of the one on.
    fn preset_list(ps: &Presets) -> (Vec<std::path::PathBuf>, Option<usize>) {
        let list = ps.kind.list();
        let at = ps
            .current
            .as_ref()
            .and_then(|c| list.iter().position(|p| p == c));
        (list, at)
    }

    unsafe fn push(st: &State, e: Edit) {
        if let Ok(mut q) = st.edits.lock() {
            q.push(e);
        }
    }

    /// The previous (-1) or next (1) preset, round from the ends.
    unsafe fn step_preset(st: &State, by: i32) {
        let Some(ps) = st.presets.borrow().as_ref().map(|p| preset_list(p)) else {
            return;
        };
        let (list, at) = ps;
        if list.is_empty() {
            return;
        }
        let n = list.len() as i32;
        let i = match at {
            Some(i) => (i as i32 + by).rem_euclid(n),
            None if by > 0 => 0,
            None => n - 1,
        };
        push(st, Edit::LoadPreset(list[i as usize].clone()));
    }

    /// WM_MOUSELEAVE (in a Windows module this crate leaves out).
    const MOUSE_LEFT: u32 = 0x02A3;

    const ID_SAVE_AS: usize = 2;
    const ID_FOLDER: usize = 3;
    const ID_DEFAULT: usize = 4;
    const ID_FIRST: usize = 100;

    /// The preset menu, opening up from the name: the presets (in
    /// sub-menus by folder when there are several), Save As and the folder.
    unsafe fn preset_menu(hwnd: HWND, st: &State, at: &RECT) {
        let Some((list, cur)) = st.presets.borrow().as_ref().map(|p| preset_list(p)) else {
            return;
        };
        let menu = CreatePopupMenu();
        let t = wide("Default Settings");
        AppendMenuW(menu, MF_STRING, ID_DEFAULT, t.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        let group = |p: &std::path::Path| {
            p.parent()
                .and_then(|d| d.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let mut groups: Vec<String> = Vec::new();
        for p in &list {
            let g = group(p);
            if !groups.contains(&g) {
                groups.push(g);
            }
        }
        let add = |m: HMENU, i: usize, p: &std::path::Path| {
            let flags = MF_STRING | if cur == Some(i) { MF_CHECKED } else { 0 };
            let t = wide(&preset_name(p).replace('&', "&&"));
            AppendMenuW(m, flags, ID_FIRST + i, t.as_ptr());
        };
        if list.is_empty() {
            let t = wide("No presets yet");
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, t.as_ptr());
        } else if groups.len() == 1 {
            for (i, p) in list.iter().enumerate() {
                add(menu, i, p);
            }
        } else {
            for g in &groups {
                let sub = CreatePopupMenu();
                for (i, p) in list.iter().enumerate() {
                    if &group(p) == g {
                        add(sub, i, p);
                    }
                }
                let holds = cur.is_some_and(|c| &group(&list[c]) == g);
                let t = wide(&g.replace('&', "&&"));
                AppendMenuW(
                    menu,
                    MF_POPUP | if holds { MF_CHECKED } else { 0 },
                    sub as usize,
                    t.as_ptr(),
                );
            }
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        let t = wide("Save As New Preset…");
        AppendMenuW(menu, MF_STRING, ID_SAVE_AS, t.as_ptr());
        let t = wide("Open Presets Folder");
        AppendMenuW(menu, MF_STRING, ID_FOLDER, t.as_ptr());
        let mut pt = POINT {
            x: at.left,
            y: at.top,
        };
        ClientToScreen(hwnd, &mut pt);
        let picked = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        ) as usize;
        DestroyMenu(menu);
        match picked {
            0 => {}
            ID_SAVE_AS => save_preset(hwnd, st, true),
            ID_DEFAULT => push(st, Edit::Default),
            ID_FOLDER => {
                let folder = st.presets.borrow().as_ref().and_then(|p| p.folder.clone());
                if let Some(f) = folder {
                    let _ = std::fs::create_dir_all(&f);
                    let _ = std::process::Command::new("explorer").arg(&f).spawn();
                }
            }
            i if i >= ID_FIRST && i - ID_FIRST < list.len() => {
                push(st, Edit::LoadPreset(list[i - ID_FIRST].clone()));
            }
            _ => {}
        }
    }

    /// Save: over the preset on (when it is one of the user's), else under
    /// a name asked for. `as_new` always asks.
    unsafe fn save_preset(hwnd: HWND, st: &State, as_new: bool) {
        let (folder, current, exts) = match st.presets.borrow().as_ref() {
            Some(p) => (p.folder.clone(), p.current.clone(), p.kind.exts()),
            None => return,
        };
        let Some(folder) = folder else {
            let t = wide("There is no folder to save presets in.");
            let c = wide("Save Preset");
            MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONWARNING);
            return;
        };
        let mine = current.as_ref().filter(|c| c.starts_with(&folder)).cloned();
        if let (false, Some(path)) = (as_new, &mine) {
            push(st, Edit::SavePreset(path.clone()));
            return;
        }
        let start = current
            .as_ref()
            .map(|c| preset_name(c))
            .unwrap_or_else(|| "New Preset".into());
        let Some(name) = ask_name(hwnd, &start) else {
            return;
        };
        let name: String = name
            .chars()
            .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            .collect::<String>()
            .trim()
            .trim_end_matches('.')
            .to_string();
        if name.is_empty() {
            return;
        }
        // (A VST 2 preset may end up the other extension; either one
        // already there counts.)
        let path = folder.join(format!("{name}.{}", exts[0]));
        let taken = exts
            .iter()
            .map(|x| folder.join(format!("{name}.{x}")))
            .find(|p| p.exists());
        if taken.is_some() && taken.as_ref() != mine.as_ref() {
            let t = wide(&format!("A preset called \"{name}\" already exists. Replace it?"));
            let c = wide("Save Preset");
            if MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION) != IDYES {
                return;
            }
        }
        push(st, Edit::SavePreset(path));
    }

    thread_local! {
        static ASKED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    }

    const ID_NAME: i32 = 100;

    unsafe extern "system" fn name_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
        match msg {
            WM_INITDIALOG => {
                SetDlgItemTextW(h, ID_NAME, lp as *const u16);
                // Everything picked, so typing replaces it.
                SendDlgItemMessageW(h, ID_NAME, 0x00B1, 0, -1);
                windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(GetDlgItem(h, ID_NAME));
                0
            }
            WM_COMMAND => match (wp & 0xffff) as i32 {
                1 => {
                    let mut buf = [0u16; 260];
                    let n = GetDlgItemTextW(h, ID_NAME, buf.as_mut_ptr(), buf.len() as i32);
                    let s = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
                    ASKED.with(|a| *a.borrow_mut() = Some(s));
                    EndDialog(h, 1);
                    1
                }
                2 => {
                    EndDialog(h, 0);
                    1
                }
                _ => 0,
            },
            _ => 0,
        }
    }

    /// Asks for a preset's name in a small box over `owner`.
    unsafe fn ask_name(owner: HWND, start: &str) -> Option<String> {
        // An in-memory dialog: the box, a label, the name, Save, Cancel.
        let mut t: Vec<u16> = Vec::new();
        let dw = |t: &mut Vec<u16>, v: u32| {
            t.push(v as u16);
            t.push((v >> 16) as u16);
        };
        let s = |t: &mut Vec<u16>, v: &str| {
            t.extend(v.encode_utf16());
            t.push(0);
        };
        let align = |t: &mut Vec<u16>| {
            if t.len() % 2 == 1 {
                t.push(0);
            }
        };
        // DS_SETFONT | DS_MODALFRAME | DS_CENTER | WS_POPUP | WS_CAPTION | WS_SYSMENU
        dw(&mut t, 0x40 | 0x80 | 0x0800 | 0x8000_0000 | 0x00C0_0000 | 0x0008_0000);
        dw(&mut t, 0);
        t.push(4);
        for v in [0i16, 0, 200, 60] {
            t.push(v as u16);
        }
        t.push(0); // no menu
        t.push(0); // the standard dialog class
        s(&mut t, "Save Preset");
        t.push(9);
        s(&mut t, "Segoe UI");
        let child = 0x4000_0000 | 0x1000_0000; // WS_CHILD | WS_VISIBLE
        let tab = 0x0001_0000; // WS_TABSTOP
        let item = |t: &mut Vec<u16>, style: u32, r: [i16; 4], id: u16, class: u16, title: &str| {
            align(t);
            dw(t, style);
            dw(t, 0);
            for v in r {
                t.push(v as u16);
            }
            t.push(id);
            t.push(0xFFFF);
            t.push(class);
            s(t, title);
            t.push(0);
        };
        item(&mut t, child, [7, 7, 186, 9], 0xFFFF, 0x0082, "Preset name:");
        // WS_BORDER | ES_AUTOHSCROLL
        item(&mut t, child | tab | 0x0080_0000 | 0x80, [7, 18, 186, 13], ID_NAME as u16, 0x0081, "");
        // BS_DEFPUSHBUTTON
        item(&mut t, child | tab | 1, [89, 39, 50, 14], 1, 0x0080, "Save");
        item(&mut t, child | tab, [143, 39, 50, 14], 2, 0x0080, "Cancel");
        // Held in u32s, so the template starts on a 4-byte boundary.
        align(&mut t);
        let mut buf = vec![0u32; t.len() / 2];
        std::ptr::copy_nonoverlapping(t.as_ptr(), buf.as_mut_ptr().cast::<u16>(), t.len());
        let first = wide(start);
        ASKED.with(|a| *a.borrow_mut() = None);
        let r = DialogBoxIndirectParamW(
            GetModuleHandleW(std::ptr::null()),
            buf.as_ptr().cast(),
            owner,
            Some(name_proc),
            first.as_ptr() as LPARAM,
        );
        if r == 1 {
            ASKED.with(|a| a.borrow_mut().take())
        } else {
            None
        }
    }

    /// The DPI of the screen the window will open on.
    unsafe fn monitor_dpi(owner: HWND) -> u32 {
        // Ask while DPI aware, or Windows answers 96 for everyone.
        let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mon = if owner.is_null() {
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST)
        };
        let (mut x, mut y) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y) != 0 {
            x = 96;
        }
        SetThreadDpiAwarenessContext(old);
        x
    }

    /// The scale a window [`Window::open_with`] makes for `owner` will
    /// have: the screen's when it is made DPI aware (sizes are then
    /// pixels), 1 when Windows stretches it. For plug-ins that are told
    /// the scale before their window exists (CLAP's `set_scale`).
    pub fn planned_scale(owner: u64) -> f64 {
        unsafe {
            let dpi = monitor_dpi(owner as HWND);
            if super::scale_aware(dpi, std::env::var("AF2_PLUGIN_DPI").ok().as_deref()) {
                f64::from(dpi) / 96.0
            } else {
                1.0
            }
        }
    }

    /// An open plug-in window. Dropping it closes it.
    pub struct Window {
        top: HWND,
        state: *mut State,
        _frame: Option<ComWrapper<Frame>>,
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
            let raw = controller.createView(c"editor".as_ptr());
            let view = ComPtr::<IPlugView>::from_raw(raw)
                .ok_or("This plug-in has no window of its own.")?;
            if view.isPlatformTypeSupported(c"HWND".as_ptr()) != kResultTrue {
                return Err("This plug-in's window does not work on Windows.".into());
            }
            register();
            let owner = owner as HWND;
            let dpi = monitor_dpi(owner);
            let aware = super::scale_aware(dpi, std::env::var("AF2_PLUGIN_DPI").ok().as_deref());
            let old = SetThreadDpiAwarenessContext(if aware {
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            } else {
                DPI_AWARENESS_CONTEXT_UNAWARE
            });
            let scale = if aware { dpi as f32 / 96.0 } else { 1.0 };
            if aware {
                if let Some(s) = view.cast::<IPlugViewContentScaleSupport>() {
                    s.setContentScaleFactor(scale);
                }
            }
            let strip = (STRIP as f32 * scale).round() as i32;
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
            let mut style =
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
            if resizable {
                style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
            }
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h + strip,
            };
            AdjustWindowRectExForDpi(&mut rc, style, 0, 0, if aware { dpi } else { 96 });
            let inst = GetModuleHandleW(std::ptr::null());
            let class = wide(TOP_CLASS);
            let name = wide(title);
            let top = CreateWindowExW(
                0,
                class.as_ptr(),
                name.as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                rc.right - rc.left,
                rc.bottom - rc.top,
                owner,
                std::ptr::null_mut(),
                inst,
                std::ptr::null(),
            );
            if top.is_null() {
                SetThreadDpiAwarenessContext(old);
                return Err("The window could not be made.".into());
            }
            let vclass = wide(VIEW_CLASS);
            let child = CreateWindowExW(
                0,
                vclass.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                w,
                h,
                top,
                std::ptr::null_mut(),
                inst,
                std::ptr::null(),
            );
            SetThreadDpiAwarenessContext(old);
            let state = Box::into_raw(Box::new(State {
                view: Box::new(Vst3View(view.clone())),
                child,
                strip,
                bypassed: Cell::new(bypassed),
                keys: Cell::new(0),
                resizable,
                edits,
                following: Cell::new(false),
                last_focus: Cell::new(std::ptr::null_mut()),
                readout: Default::default(),
                readout_at: Cell::new(None),
                presets: Default::default(),
                hover: Cell::new(Part::None),
            }));
            SetWindowLongPtrW(top, GWLP_USERDATA, state as isize);
            let frame = ComWrapper::new(Frame {
                top: Cell::new(top),
                strip: Cell::new(strip),
                state: Cell::new(state),
            });
            if let Some(f) = frame.to_com_ptr::<IPlugFrame>() {
                view.setFrame(f.as_ptr());
            }
            if view.attached(child, c"HWND".as_ptr()) != kResultOk {
                view.setFrame(std::ptr::null_mut());
                SetWindowLongPtrW(top, GWLP_USERDATA, 0);
                DestroyWindow(top);
                drop(Box::from_raw(state));
                return Err("The plug-in would not open its window.".into());
            }
            ShowWindow(top, SW_SHOW);
            SetForegroundWindow(top);
            give_focus(top, &*state);
            Ok(Window {
                top,
                state,
                _frame: Some(frame),
            })
        }

        /// A window for a VST 2 plug-in's editor: `attach` is handed the
        /// view window (an HWND) to open the editor in, and returns its
        /// size, or None when it would not open. DPI aware or stretched by
        /// the same rule as a VST3 window ([`super::scale_aware`]): VST 2
        /// has no way to tell a plug-in the screen's scale, and a plug-in
        /// that scales itself (JUCE) in a stretched window at an in-between
        /// scale (115%) drew small and off to one side, or too big and
        /// cut off. Aware, sizes are pixels and the plug-in sees the
        /// screen as it is.
        #[allow(clippy::too_many_arguments)]
        pub fn open_with(
            view: Box<dyn View>,
            size: (i32, i32),
            resizable: bool,
            title: &str,
            owner: u64,
            bypassed: bool,
            edits: Edits,
            attach: &mut dyn FnMut(HWND) -> Option<(i32, i32)>,
        ) -> Result<Window, String> {
            unsafe {
                register();
                let owner = owner as HWND;
                let dpi = monitor_dpi(owner);
                let aware =
                    super::scale_aware(dpi, std::env::var("AF2_PLUGIN_DPI").ok().as_deref());
                let old = SetThreadDpiAwarenessContext(if aware {
                    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
                } else {
                    DPI_AWARENESS_CONTEXT_UNAWARE
                });
                let strip = if aware {
                    (STRIP as f32 * dpi as f32 / 96.0).round() as i32
                } else {
                    STRIP
                };
                let (w, h) = (size.0.max(100), size.1.max(60));
                let mut style =
                    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
                if resizable {
                    style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
                }
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h + strip,
                };
                AdjustWindowRectExForDpi(&mut rc, style, 0, 0, if aware { dpi } else { 96 });
                let inst = GetModuleHandleW(std::ptr::null());
                let class = wide(TOP_CLASS);
                let name = wide(title);
                let top = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    name.as_ptr(),
                    style,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    owner,
                    std::ptr::null_mut(),
                    inst,
                    std::ptr::null(),
                );
                if top.is_null() {
                    SetThreadDpiAwarenessContext(old);
                    return Err("The window could not be made.".into());
                }
                let vclass = wide(VIEW_CLASS);
                let child = CreateWindowExW(
                    0,
                    vclass.as_ptr(),
                    std::ptr::null(),
                    WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                    0,
                    0,
                    w,
                    h,
                    top,
                    std::ptr::null_mut(),
                    inst,
                    std::ptr::null(),
                );
                let state = Box::into_raw(Box::new(State {
                    view,
                    child,
                    strip,
                    bypassed: Cell::new(bypassed),
                    keys: Cell::new(0),
                    resizable,
                    edits,
                    following: Cell::new(false),
                    last_focus: Cell::new(std::ptr::null_mut()),
                    readout: Default::default(),
                    readout_at: Cell::new(None),
                    presets: Default::default(),
                    hover: Cell::new(Part::None),
                }));
                SetWindowLongPtrW(top, GWLP_USERDATA, state as isize);
                let opened = attach(child);
                SetThreadDpiAwarenessContext(old);
                let Some((w2, h2)) = opened else {
                    SetWindowLongPtrW(top, GWLP_USERDATA, 0);
                    DestroyWindow(top);
                    drop(Box::from_raw(state));
                    return Err("The plug-in would not open its window.".into());
                };
                let window = Window {
                    top,
                    state,
                    _frame: None,
                };
                if (w2, h2) != (w, h) && w2 > 0 && h2 > 0 {
                    window.resize(w2, h2);
                }
                // Some size their own window on opening without saying.
                window.follow_plugin();
                ShowWindow(top, SW_SHOW);
                SetForegroundWindow(top);
                give_focus(top, &*state);
                Ok(window)
            }
        }

        /// The plug-in asked for a view of `w` by `h`.
        pub fn resize(&self, w: i32, h: i32) {
            unsafe {
                let st = &*self.state;
                st.following.set(true);
                fit_top(self.top, w, h + st.strip);
                st.following.set(false);
                fit_child(self.top, st);
            }
        }

        /// Fits the window to the plug-in's own window inside it, when the
        /// plug-in sized that itself without asking (a VST 2 editor
        /// switched to a bigger view, or scaling itself): otherwise it is
        /// cut off at the right and bottom, or leaves a band. For windows
        /// the user cannot resize. True when it changed.
        pub fn follow_plugin(&self) -> bool {
            unsafe {
                let st = &*self.state;
                if st.resizable {
                    return false;
                }
                in_dpi_of(self.top, || {
                    let c = GetWindow(st.child, GW_CHILD);
                    if c.is_null() || IsWindowVisible(c) == 0 {
                        return false;
                    }
                    let mut r: RECT = std::mem::zeroed();
                    GetWindowRect(c, &mut r);
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    let mut v: RECT = std::mem::zeroed();
                    GetClientRect(st.child, &mut v);
                    if w < 50 || h < 30 || (w, h) == (v.right, v.bottom) {
                        return false;
                    }
                    st.following.set(true);
                    fit_top_now(self.top, w, h + st.strip);
                    st.following.set(false);
                    fit_child_now(self.top, st);
                    true
                })
            }
        }

        /// Whether the window is showing (not hidden or minimised).
        pub fn visible(&self) -> bool {
            unsafe { IsWindowVisible(self.top) != 0 && IsIconic(self.top) == 0 }
        }

        /// Shows the control being turned and its value in the strip.
        pub fn set_readout(&self, text: &str) {
            unsafe {
                let st = &*self.state;
                *st.readout.borrow_mut() = text.to_string();
                st.readout_at.set(Some(std::time::Instant::now()));
                self.redraw_strip();
            }
        }

        /// Clears the readout once the control has been still a while.
        pub fn tick(&self) {
            unsafe {
                let st = &*self.state;
                if st
                    .readout_at
                    .get()
                    .is_some_and(|t| t.elapsed() > std::time::Duration::from_millis(1500))
                {
                    st.readout_at.set(None);
                    st.readout.borrow_mut().clear();
                    self.redraw_strip();
                }
            }
        }

        unsafe fn redraw_strip(&self) {
            let st = &*self.state;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(self.top, &mut rc);
            rc.top = rc.bottom - st.strip;
            InvalidateRect(self.top, &rc, 0);
        }

        /// Puts presets on the bar: `kind`'s, saved to `folder`, `current`
        /// the one last picked.
        pub fn set_presets(
            &self,
            kind: crate::presets::Kind,
            folder: Option<std::path::PathBuf>,
            current: Option<&std::path::Path>,
        ) {
            unsafe {
                let st = &*self.state;
                *st.presets.borrow_mut() = Some(Presets {
                    kind,
                    folder,
                    current: current.map(|p| p.to_path_buf()),
                });
                self.redraw_strip();
            }
        }

        /// The preset now loaded (None: none, or changed since).
        pub fn set_preset(&self, current: Option<&std::path::Path>) {
            unsafe {
                let st = &*self.state;
                if let Some(p) = st.presets.borrow_mut().as_mut() {
                    p.current = current.map(|p| p.to_path_buf());
                }
                self.redraw_strip();
            }
        }

        /// Clicks a part of the bar ("power", "prev", "next", "save") the
        /// way the mouse does, for tests; "default" picks Default Settings
        /// in the preset menu.
        #[doc(hidden)]
        pub fn click(&self, part: &str) {
            unsafe {
                let st = &*self.state;
                let bar = layout(self.top, st);
                let r = match part {
                    "default" => {
                        push(st, Edit::Default);
                        return;
                    }
                    "power" => bar.power,
                    "apply" | "rack" => match if part == "apply" { bar.apply } else { bar.add } {
                        Some(r) => r,
                        None => return,
                    },
                    "prev" => bar.prev,
                    "next" => bar.next,
                    "save" => bar.save,
                    _ => return,
                };
                let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
                let lp = ((y as u32) << 16 | (x as u32 & 0xffff)) as LPARAM;
                SendMessageW(self.top, WM_LBUTTONDOWN, 0, lp);
            }
        }

        /// A message over the window (a preset that would not load).
        pub fn alert(&self, text: &str) {
            let t = wide(text);
            let cap = wide("AudiForm 2");
            unsafe {
                MessageBoxW(self.top, t.as_ptr(), cap.as_ptr(), MB_OK | MB_ICONWARNING);
            }
        }

        pub fn set_bypassed(&self, b: bool) {
            unsafe {
                (*self.state).bypassed.set(b);
                InvalidateRect(self.top, std::ptr::null(), 0);
            }
        }

        /// The keys for the open file (see [`crate::protocol::Request::ShowKeys`]).
        pub fn set_keys(&self, keys: u8) {
            unsafe {
                (*self.state).keys.set(keys);
                InvalidateRect(self.top, std::ptr::null(), 0);
            }
        }

        pub fn hide(&self) {
            unsafe {
                ShowWindow(self.top, SW_HIDE);
            }
        }

        /// A new title (the track or slot may have been renamed since).
        pub fn set_title(&self, title: &str) {
            let t = wide(title);
            unsafe {
                SetWindowTextW(self.top, t.as_ptr());
            }
        }

        pub fn show(&self) {
            unsafe {
                if IsIconic(self.top) != 0 {
                    ShowWindow(self.top, SW_RESTORE);
                }
                ShowWindow(self.top, SW_SHOW);
                SetForegroundWindow(self.top);
                give_focus(self.top, &*self.state);
            }
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            unsafe {
                let st = &*self.state;
                st.view.removed();
                SetWindowLongPtrW(self.top, GWLP_USERDATA, 0);
                DestroyWindow(self.top);
                drop(Box::from_raw(self.state));
            }
        }
    }

    /// Runs this thread's window messages. Called on every pass of the
    /// host's main loop while any plug-in is loaded, window or not: many
    /// plug-ins finish loading through timers and window messages.
    pub fn pump_messages() {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if space_for_app(&msg) {
                    continue;
                }
                if keys_to_view(&msg) {
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// Keys that land on our own frame or view window (the plug-in has no
    /// window of its own that takes the keyboard) go to the plug-in
    /// through `IPlugView::onKeyDown` / `onKeyUp`, as the VST 3 standard
    /// has it. True when the plug-in took the key.
    unsafe fn keys_to_view(msg: &MSG) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetKeyState, MapVirtualKeyW, MAPVK_VK_TO_CHAR, VK_CONTROL, VK_MENU, VK_SHIFT,
        };
        let down = matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN);
        let up = matches!(msg.message, WM_KEYUP | WM_SYSKEYUP);
        if !down && !up {
            return false;
        }
        let root = GetAncestor(msg.hwnd, GA_ROOT);
        let Some(st) = (if root.is_null() { None } else { state_of(root) }) else {
            return false;
        };
        // The plug-in's own windows hear their keys as usual.
        if msg.hwnd != root && msg.hwnd != st.child {
            return false;
        }
        let vk = msg.wParam as u16;
        let code = super::vst_key_code(vk);
        let ch = if code == 0 {
            MapVirtualKeyW(vk as u32, MAPVK_VK_TO_CHAR) & 0xffff
        } else {
            0
        };
        let mut key = char::from_u32(ch).unwrap_or('\0');
        if GetKeyState(VK_SHIFT as i32) >= 0 {
            key = key.to_ascii_lowercase();
        }
        if key == '\0' && code == 0 {
            return false;
        }
        let mut mods = 0i16;
        if GetKeyState(VK_SHIFT as i32) < 0 {
            mods |= 1;
        }
        if GetKeyState(VK_MENU as i32) < 0 {
            mods |= 2;
        }
        if GetKeyState(VK_CONTROL as i32) < 0 {
            // VST 3: kCommandKey is Ctrl on Windows.
            mods |= 4;
        }
        let k = key as u32 as u16;
        st.view.key(down, k, code, mods)
    }

    /// Space (no Ctrl or Alt) in a plug-in window, outside a text box,
    /// plays or stops the app instead: reported, and kept from the plug-in.
    unsafe fn space_for_app(msg: &MSG) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT, VK_SPACE,
        };
        let key = matches!(msg.message, WM_KEYDOWN | WM_KEYUP) && msg.wParam == VK_SPACE as usize;
        let ch = msg.message == WM_CHAR && msg.wParam == ' ' as usize;
        if !key && !ch {
            return false;
        }
        if GetKeyState(VK_CONTROL as i32) < 0 || GetKeyState(VK_MENU as i32) < 0 {
            return false;
        }
        let root = GetAncestor(msg.hwnd, GA_ROOT);
        let Some(st) = (if root.is_null() { None } else { state_of(root) }) else {
            return false;
        };
        let mut class = [0u16; 64];
        let n = GetClassNameW(msg.hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
        let name = String::from_utf16_lossy(&class[..n]).to_ascii_lowercase();
        if name.contains("edit") || name.contains("text") {
            return false;
        }
        if msg.message == WM_KEYDOWN && (msg.lParam >> 30) & 1 == 0 {
            if let Ok(mut e) = st.edits.lock() {
                e.push(Edit::Space(GetKeyState(VK_SHIFT as i32) < 0));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dpi_rule_stretches_at_whole_steps_only() {
        for dpi in [96, 120, 144, 168, 192] {
            assert!(!super::scale_aware(dpi, None), "{dpi}");
        }
        for dpi in [110, 106, 130] {
            assert!(super::scale_aware(dpi, None), "{dpi}");
        }
        assert!(super::scale_aware(96, Some("aware")));
        assert!(!super::scale_aware(110, Some(" Stretch ")));
    }

    #[test]
    fn key_codes_follow_the_vst3_table() {
        use vst3::Steinberg::VirtualKeyCodes_::*;
        assert_eq!(super::vst_key_code(0x08), KEY_BACK as i16);
        assert_eq!(super::vst_key_code(0x0D), KEY_RETURN as i16);
        assert_eq!(super::vst_key_code(0x21), KEY_PAGEUP as i16);
        assert_eq!(super::vst_key_code(0x2E), KEY_DELETE as i16);
        assert_eq!(super::vst_key_code(0x65), KEY_NUMPAD5 as i16);
        assert_eq!(super::vst_key_code(0x7B), KEY_F12 as i16);
        assert_eq!(super::vst_key_code(0x12), KEY_ALT as i16);
        // Letters and digits are characters, not codes.
        assert_eq!(super::vst_key_code(b'A' as u16), 0);
        assert_eq!(super::vst_key_code(b'7' as u16), 0);
    }
}
