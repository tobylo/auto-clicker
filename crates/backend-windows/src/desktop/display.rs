//! The on-screen display seen from outside (WN11): its windows, the
//! colours on the screen, which window is above which, and a window of the
//! test's own under it that counts the clicks and keys it gets.

use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CLR_INVALID, GetDC, GetPixel, ReleaseDC};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GW_HWNDNEXT,
    GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetMessageW, GetTopWindow, GetWindow,
    GetWindowLongPtrW, GetWindowThreadProcessId, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, UnregisterClassW, WM_APP, WM_DESTROY, WM_KEYUP, WM_LBUTTONUP, WNDCLASSW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use super::{Area, Point, Process, area_of, visible};
use crate::message::wide;
use crate::on_screen::CLASS_PREFIX;

/// Asks the window under to close.
const WM_CLOSE_UNDER: u32 = WM_APP + 1;
/// How long the window under may take to close: far above what it takes.
const CLOSE: Duration = Duration::from_secs(10);

static CLASSES: AtomicU64 = AtomicU64::new(0);
/// The clicks and key-ups the window under got, and where the last click
/// was in it (x in the high half, y in the low).
static CLICKS: AtomicU32 = AtomicU32::new(0);
static KEYS: AtomicU32 = AtomicU32::new(0);
static LAST_CLICK: AtomicI64 = AtomicI64::new(-1);

/// One of the display's windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayWindow(HWND);

/// The visible display windows of `process`, in Windows' order, front
/// first.
#[allow(unsafe_code)]
pub fn display_windows(Process(pid): Process) -> Vec<DisplayWindow> {
    top_level()
        .into_iter()
        .filter(|&window| {
            let mut owner = 0u32;
            // SAFETY: any handle may be asked; `owner` is live.
            unsafe { GetWindowThreadProcessId(window, &mut owner) };
            owner == pid && visible(window) && class_of(window).starts_with(CLASS_PREFIX)
        })
        .map(DisplayWindow)
        .collect()
}

impl DisplayWindow {
    /// Where it is on the screen.
    pub fn area(self) -> Option<Area> {
        area_of(self.0)
    }

    /// Its extended style.
    #[allow(unsafe_code)]
    pub fn ex_style(self) -> u32 {
        // SAFETY: any handle may be asked.
        unsafe { GetWindowLongPtrW(self.0, GWL_EXSTYLE) as u32 }
    }

    /// Whether it is in front.
    #[allow(unsafe_code)]
    pub fn in_front(self) -> bool {
        // SAFETY: no arguments.
        unsafe { GetForegroundWindow() == self.0 }
    }

    /// Whether it is above `under` in Windows' order.
    pub fn above(self, under: &Under) -> bool {
        let order = z_order();
        let place = |window| order.iter().position(|&each| each == window);
        matches!((place(self.0), place(under.hwnd())), (Some(a), Some(b)) if a < b)
    }
}

/// Every top-level window, front first.
#[allow(unsafe_code)]
fn top_level() -> Vec<HWND> {
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the callback is a plain function; `all` outlives the call.
    unsafe { EnumWindows(Some(listed), &raw mut all as LPARAM) };
    all
}

#[allow(unsafe_code)]
unsafe extern "system" fn listed(window: HWND, all: LPARAM) -> i32 {
    // SAFETY: `all` is the vector `top_level` passed.
    unsafe { (*(all as *mut Vec<HWND>)).push(window) };
    1
}

/// Every top-level window in Windows' order, front first.
#[allow(unsafe_code)]
fn z_order() -> Vec<HWND> {
    let mut order = Vec::new();
    // SAFETY: the desktop's first child, then each next; a window gone
    // meanwhile ends the walk early.
    let mut window = unsafe { GetTopWindow(null_mut()) };
    while !window.is_null() && order.len() < 100_000 {
        order.push(window);
        // SAFETY: as above.
        window = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    order
}

#[allow(unsafe_code)]
fn class_of(window: HWND) -> String {
    let mut name = [0u16; 256];
    // SAFETY: `name` is live and its length given.
    let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), 256) };
    String::from_utf16_lossy(&name[..usize::try_from(length).unwrap_or(0)])
}

/// The colour on the screen at `at`, as red, green and blue; `None` off
/// the screen.
#[allow(unsafe_code)]
pub fn colour_at(at: Point) -> Option<(u8, u8, u8)> {
    // SAFETY: the screen's context, released below.
    let dc = unsafe { GetDC(null_mut()) };
    // SAFETY: the context above.
    let colour = unsafe { GetPixel(dc, at.x, at.y) };
    // SAFETY: the context taken above, released once.
    unsafe { ReleaseDC(null_mut(), dc) };
    (colour != CLR_INVALID).then(|| {
        let [red, green, blue, _] = colour.to_le_bytes();
        (red, green, blue)
    })
}

/// How many GDI objects this process holds.
#[allow(unsafe_code)]
pub fn gdi_objects() -> u32 {
    // SAFETY: the pseudo handle of this process, which needs no closing.
    unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
}

/// A window of the test's own, on a thread of its own until dropped,
/// counting the clicks and key-ups it gets.
pub struct Under {
    window: usize,
    thread: Option<JoinHandle<()>>,
    /// Hears once the thread is done.
    ended: mpsc::Receiver<()>,
}

impl Under {
    /// Opens a window over `area`, topmost when `topmost`. Click it to
    /// bring it in front.
    ///
    /// # Errors
    /// The window could not be made.
    pub fn open(area: Area, topmost: bool) -> io::Result<Under> {
        let (ready, made) = mpsc::sync_channel(0);
        let (end, ended) = mpsc::channel();
        let thread = thread::spawn(move || {
            serve(area, topmost, &ready);
            let _ = end.send(());
        });
        let window = made
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| io::Error::other("the window was not made in time"))??;
        Ok(Under {
            window,
            thread: Some(thread),
            ended,
        })
    }

    /// The clicks and key-ups it got since the process started, and where
    /// in it the last click was.
    pub fn got() -> (u32, u32, Option<Point>) {
        // The counts first: a click's place is stored before its count, so
        // the place read after is at least as new as the count.
        let (clicks, keys) = (CLICKS.load(Ordering::Acquire), KEYS.load(Ordering::Acquire));
        let last = LAST_CLICK.load(Ordering::Acquire);
        let at = (last >= 0).then_some(Point {
            x: (last >> 32) as i32,
            y: last as i32,
        });
        (clicks, keys, at)
    }

    /// Whether it is in front.
    #[allow(unsafe_code)]
    pub fn in_front(&self) -> bool {
        // SAFETY: no arguments.
        unsafe { GetForegroundWindow() == self.hwnd() }
    }

    fn hwnd(&self) -> HWND {
        self.window as HWND
    }
}

impl Drop for Under {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the window's thread destroys it on this message.
        let posted = unsafe { PostMessageW(self.hwnd(), WM_CLOSE_UNDER, 0, 0) } != 0;
        // Joined only once it said it is done, within a bound: a thread
        // stalled in Windows is left to end with the process, so a failing
        // test still reports, and a passing one fails for it.
        let done = posted && self.ended.recv_timeout(CLOSE).is_ok();
        if let Some(thread) = self.thread.take().filter(|_| done) {
            let _ = thread.join();
        } else if !std::thread::panicking() {
            panic!("the window under did not close within {CLOSE:?}");
        }
    }
}

#[allow(unsafe_code)]
fn serve(area: Area, topmost: bool, ready: &mpsc::SyncSender<io::Result<usize>>) {
    let class = wide(&format!(
        "auto-clicker-test.under.{}.{}",
        std::process::id(),
        CLASSES.fetch_add(1, Ordering::Relaxed)
    ));
    // SAFETY: this program's own module.
    let instance = unsafe { GetModuleHandleW(null()) };
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(procedure),
        hInstance: instance,
        lpszClassName: class.as_ptr(),
        ..WNDCLASSW::default()
    };
    // SAFETY: fully set; the name outlives the class.
    if unsafe { RegisterClassW(&window_class) } == 0 {
        let _ = ready.send(Err(io::Error::last_os_error()));
        return;
    }
    let style = if topmost { WS_EX_TOPMOST } else { 0 };
    // SAFETY: the class above; no title, parent or menu.
    let hwnd = unsafe {
        CreateWindowExW(
            style,
            class.as_ptr(),
            null(),
            WS_POPUP | WS_VISIBLE,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    let made = if hwnd.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(hwnd as usize)
    };
    if ready.send(made).is_ok() && !hwnd.is_null() {
        let mut message = MSG::default();
        // SAFETY: `message` is a live `MSG`; every message of this thread.
        while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
            // SAFETY: just filled in by `GetMessageW`.
            unsafe { DispatchMessageW(&message) };
        }
    } else if !hwnd.is_null() {
        // SAFETY: this thread's window, which no one else knows of.
        unsafe { DestroyWindow(hwnd) };
    }
    // SAFETY: the class registered above, its window gone.
    unsafe { UnregisterClassW(class.as_ptr(), instance) };
}

#[allow(unsafe_code)]
unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE_UNDER => {
            // SAFETY: this thread's window.
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            // SAFETY: no arguments but the exit code.
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_LBUTTONUP => {
            // The client position, as signed 16-bit halves.
            let (x, y) = (i64::from(lparam as i16), i64::from((lparam >> 16) as i16));
            LAST_CLICK.store((x << 32) | (y & 0xffff_ffff), Ordering::Release);
            CLICKS.fetch_add(1, Ordering::AcqRel);
            0
        }
        WM_KEYUP => {
            KEYS.fetch_add(1, Ordering::AcqRel);
            0
        }
        // SAFETY: what Windows passed in.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}
