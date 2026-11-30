//! The display's windows and its foreground hook: what core's `Placed`
//! tells the desktop to draw, move or remove, done in Win32.

use std::cell::RefCell;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

use auto_clicker_core::log;
use auto_clicker_core::on_screen::placed::{Drawing, Surfaces};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
    HGDIOBJ, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EVENT_SYSTEM_FOREGROUND, GW_OWNER, GetWindow,
    HWND_TOPMOST, RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetWindowPos, ShowWindow, ULW_ALPHA, UnregisterClassW, UpdateLayeredWindow, WINDOW_EX_STYLE,
    WINEVENT_OUTOFCONTEXT, WM_DPICHANGED, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use super::owe_screens;
use crate::message::wide;

/// Topmost, layered with a picture of its own, passing every click to the
/// window below whichever thread owns it, never activated and never on the
/// taskbar (0006 point 8).
const EX_STYLE: WINDOW_EX_STYLE =
    WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
/// The prefix of the windows' class, which the device tests look for.
pub(crate) const CLASS_PREFIX: &str = "auto-clicker.on-screen";

/// Names each thread's class apart, so tests can run several.
static CLASSES: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// The windows the foreground hook puts on top again: a copy of the
    /// desktop's, read by the hook while the desktop may be in use, and
    /// never borrowed across a call to Windows.
    static RAISED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// The class's name, once registered.
    static CLASS: RefCell<Option<Vec<u16>>> = const { RefCell::new(None) };
}

/// The display's windows, one per monitor by its place (null for none),
/// their owner, and the hook while one shows.
pub(super) struct Desktop {
    pub(super) owner: HWND,
    windows: Vec<HWND>,
    hook: HWINEVENTHOOK,
}

impl Default for Desktop {
    fn default() -> Desktop {
        Desktop {
            owner: null_mut(),
            windows: Vec::new(),
            hook: null_mut(),
        }
    }
}

impl Desktop {
    /// How many windows exist, and whether the hook does.
    pub(super) fn exists(&self) -> (usize, bool) {
        let windows = self.windows.iter().filter(|window| !window.is_null());
        (windows.count(), !self.hook.is_null())
    }

    /// Tells the hook which windows to put on top.
    fn share(&self) {
        let live = self.windows.iter().filter(|window| !window.is_null());
        let live: Vec<usize> = live.map(|&window| window as usize).collect();
        RAISED.set(live);
    }

    /// The window of `screen`, made at `drawing`'s place if it has none;
    /// `None` when Windows refused it.
    fn window(&mut self, screen: usize, drawing: &Drawing) -> Option<(HWND, bool)> {
        if self.windows.len() <= screen {
            self.windows.resize(screen + 1, null_mut());
        }
        let window = self.windows[screen];
        if !window.is_null() {
            return Some((window, false));
        }
        match create(self.owner, drawing) {
            Ok(window) => Some((window, true)),
            Err(err) => {
                log_refused(screen, "window", &err);
                None
            }
        }
    }
}

impl Surfaces for Desktop {
    #[allow(unsafe_code)]
    fn draw(&mut self, screen: usize, drawing: &Drawing) -> bool {
        let Some((window, new)) = self.window(screen, drawing) else {
            return false;
        };
        if let Err(err) = update(window, drawing) {
            log_refused(screen, "picture", &err);
            destroy(window);
            self.windows[screen] = null_mut();
            self.share();
            return false;
        }
        if new {
            // SAFETY: the window made above, which takes no activation.
            unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
        }
        raise(window);
        self.windows[screen] = window;
        self.share();
        true
    }

    fn remove(&mut self, screen: usize) {
        if let Some(window) = self.windows.get_mut(screen)
            && !window.is_null()
        {
            destroy(*window);
            *window = null_mut();
        }
        self.share();
    }

    #[allow(unsafe_code)]
    fn keep_on_top(&mut self, on: bool) {
        if on && self.hook.is_null() {
            // SAFETY: an out-of-context hook of this thread's, its
            // procedure a plain function; removed below.
            self.hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    null_mut(),
                    Some(foreground_changed),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            // A window activated between the last draw and the hook would
            // otherwise cover the display until the next change.
            for &window in self.windows.iter().filter(|window| !window.is_null()) {
                raise(window);
            }
            if self.hook.is_null() {
                log::line(format_args!(
                    "auto-clicker: the on-screen display cannot hear the window in front change, \
                     so a window activated later may cover it: {}",
                    io::Error::last_os_error()
                ));
            }
        } else if !on && !self.hook.is_null() {
            // SAFETY: the hook set above, on this thread, removed once.
            unsafe { UnhookWinEvent(self.hook) };
            self.hook = null_mut();
        }
    }
}

fn log_refused(screen: usize, what: &str, err: &io::Error) {
    log::line(format_args!(
        "auto-clicker: Windows refused the on-screen display's {what} on screen {screen}: {err}"
    ));
}

/// Registers the class, once.
#[allow(unsafe_code)]
fn class() -> io::Result<Vec<u16>> {
    if let Some(class) = CLASS.with_borrow(Clone::clone) {
        return Ok(class);
    }
    let n = CLASSES.fetch_add(1, Ordering::Relaxed);
    let class = wide(&format!("{CLASS_PREFIX}.{}.{n}", std::process::id()));
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(procedure),
        // SAFETY: a null name asks for this program's own module.
        hInstance: unsafe { GetModuleHandleW(null()) },
        lpszClassName: class.as_ptr(),
        ..WNDCLASSW::default()
    };
    // SAFETY: fully set; its name is NUL-terminated UTF-16 kept in `CLASS`
    // until the class is unregistered.
    if unsafe { RegisterClassW(&window_class) } == 0 {
        return Err(io::Error::last_os_error());
    }
    CLASS.set(Some(class.clone()));
    Ok(class)
}

/// Unregisters the class once no window of it is left.
#[allow(unsafe_code)]
pub(super) fn unregister_class() {
    if let Some(class) = CLASS.take() {
        // SAFETY: the class registered above with this module; a failure
        // leaves only a class name, freed with the process.
        unsafe { UnregisterClassW(class.as_ptr(), GetModuleHandleW(null())) };
    }
}

/// A new window for `drawing`, at its final place and size, so it never
/// crosses a monitor's DPI on its way there; not shown yet.
#[allow(unsafe_code)]
fn create(owner: HWND, drawing: &Drawing) -> io::Result<HWND> {
    let class = class()?;
    let (width, height) = size(drawing)?;
    // SAFETY: the class is registered; `owner` is this thread's message
    // window, so the window goes with it and shows on no taskbar.
    let window = unsafe {
        CreateWindowExW(
            EX_STYLE,
            class.as_ptr(),
            null(),
            WS_POPUP,
            drawing.left,
            drawing.top,
            width,
            height,
            owner,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(window)
}

/// The picture's size as Windows takes it.
fn size(drawing: &Drawing) -> io::Result<(i32, i32)> {
    let picture = &drawing.picture;
    match (i32::try_from(picture.width), i32::try_from(picture.height)) {
        (Ok(width), Ok(height)) => Ok((width, height)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the picture is too large",
        )),
    }
}

#[allow(unsafe_code)]
fn destroy(window: HWND) {
    // SAFETY: a display window of this thread's, destroyed once.
    unsafe { DestroyWindow(window) };
}

/// Puts `window` on top again, without activating it.
#[allow(unsafe_code)]
fn raise(window: HWND) {
    // SAFETY: any window may be asked; neither its place nor its size
    // changes, and it is not activated.
    unsafe {
        SetWindowPos(
            window,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        )
    };
}

/// Hands `drawing`'s picture to `window`, at its place: premultiplied
/// BGRA, top row first, in a section freed before this returns, since
/// Windows keeps its own copy.
#[allow(unsafe_code)]
fn update(window: HWND, drawing: &Drawing) -> io::Result<()> {
    let (width, height) = size(drawing)?;
    let picture = Section::of(drawing, width, height)?;
    let at = POINT {
        x: drawing.left,
        y: drawing.top,
    };
    let size = SIZE {
        cx: width,
        cy: height,
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: u8::MAX,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let from = POINT { x: 0, y: 0 };
    // SAFETY: `window` is a layered window of this thread's; the screen's
    // own context (null) since the palette does not change; the section's
    // context holds the picture's bitmap, `width` by `height`; the rest are
    // live values.
    let updated = unsafe {
        UpdateLayeredWindow(
            window,
            null_mut(),
            &at,
            &size,
            picture.dc,
            &from,
            0,
            &blend,
            ULW_ALPHA,
        )
    };
    if updated == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A picture in a memory context: the context, its bitmap, and the bitmap
/// it held before, put back and both freed when dropped, whatever failed.
struct Section {
    dc: HDC,
    bitmap: HBITMAP,
    held: HGDIOBJ,
}

impl Section {
    #[allow(unsafe_code)]
    fn of(drawing: &Drawing, width: i32, height: i32) -> io::Result<Section> {
        let bytes = &drawing.picture.bytes;
        // Four bytes a pixel, each row `width * 4` bytes, no padding at 32
        // bits: what the bitmap below holds, checked before it is copied.
        let length = usize::try_from(width)
            .ok()
            .zip(usize::try_from(height).ok())
            .and_then(|(width, height)| width.checked_mul(height)?.checked_mul(4));
        if length != Some(bytes.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the picture's length does not match its size",
            ));
        }
        // SAFETY: a context like the screen's, freed when dropped.
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut section = Section {
            dc,
            bitmap: null_mut(),
            held: null_mut(),
        };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative: the top row first, as the picture is.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };
        let mut bits = null_mut();
        // SAFETY: `info` describes a 32-bit top-down bitmap `width` by
        // `height`; Windows sets `bits` to its memory, which lives until
        // the bitmap is deleted.
        section.bitmap =
            unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
        if section.bitmap.is_null() || bits.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the bitmap's memory holds `width * height * 4` bytes,
        // which the picture's length was checked to be above; the two do
        // not overlap.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), bits.cast::<u8>(), bytes.len()) };
        // SAFETY: the bitmap made above, selected into its own context.
        section.held = unsafe { SelectObject(dc, section.bitmap as HGDIOBJ) };
        if section.held.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(section)
    }
}

impl Drop for Section {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the context and bitmap made in `of`; the bitmap it held
        // first is put back before either is freed, each once.
        unsafe {
            if !self.held.is_null() {
                SelectObject(self.dc, self.held);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap as HGDIOBJ);
            }
            DeleteDC(self.dc);
        }
    }
}

/// The windows' procedure: a DPI change of the monitor a window is on
/// owes the monitors a reading; the rest is Windows'. A panic is not let
/// out.
#[allow(unsafe_code)]
unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let answered = catch_unwind(AssertUnwindSafe(|| {
        (message == WM_DPICHANGED).then(|| {
            // SAFETY: any window may be asked for its owner.
            let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
            if !owner.is_null() {
                owe_screens(owner);
            }
            0
        })
    }));
    match answered {
        Ok(Some(result)) => result,
        // SAFETY: the arguments are the ones Windows passed in.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// The hook's procedure: Windows calls it on this thread, in its message
/// loop, when the window in front changes. Every display window goes on
/// top again; a panic is not let out.
#[allow(unsafe_code)]
unsafe extern "system" fn foreground_changed(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _window: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let _ = catch_unwind(|| {
        // Copied out: no borrow is held while Windows is called.
        for window in RAISED.with_borrow(Clone::clone) {
            raise(window as HWND);
        }
    });
}
