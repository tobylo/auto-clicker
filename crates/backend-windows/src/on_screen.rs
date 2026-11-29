//! The on-screen display on Windows (WN11, O01's invariants): a tray
//! start's countdown in the middle of every monitor, and a run's badge in a
//! corner of each, drawn as on Linux (core's `on_screen`).
//!
//! - **The message thread owns it (M5 decision 4, O1).** The runtime hands
//!   over what should show through one slot, with one post on its way at
//!   most, so what it gives meanwhile replaces what waits and nothing the
//!   controller does waits on the display (O2). The thread tells nothing
//!   back.
//! - **Only while something shows (O5, N2).** Each monitor gets a window of
//!   its own, made when something shows on it and destroyed when nothing
//!   does, with the foreground hook below; while nothing shows, none of
//!   them exists. Nothing redraws but a change of what shows, of the
//!   screens or of the window in front.
//! - **Taking nothing (O6, N4, 0006 point 8).** The windows are topmost,
//!   layered, transparent to the pointer, never activated and never on the
//!   taskbar, shown without activating, and owned by the message window.
//!   Their picture is handed to Windows whole (`UpdateLayeredWindow`), so
//!   nothing paints them later and no bitmap is kept.
//! - **On top (#119).** Each content change puts every window on top
//!   again, and while one shows an out-of-context foreground hook does at
//!   each change of the window in front, since a topmost window activated
//!   later covers them.
//! - **The screens.** The monitors are read at each show of another kind
//!   and at every display message (a swap of the primary monitor moves
//!   every monitor and leaves the layout as it was), and a window that
//!   hears its monitor's DPI change has them read again.
//! - **Every exit removes it (O7).** The message window's end destroys the
//!   windows and the hook, and Windows destroys owned windows with their
//!   owner should anything else end it.
//!
//! The thread's state is taken out while it is used, so a message Windows
//! sends meanwhile never finds it borrowed: such a message is posted again
//! and handled once the work in hand is done.

mod surface;

use std::cell::{Cell, RefCell};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use auto_clicker_core::on_screen::placed::Placed;
use auto_clicker_core::on_screen::{Shows, Wanted};
use windows_sys::Win32::Foundation::{HWND, LRESULT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PostMessageW, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED,
};

use crate::message_thread::Remote;
use crate::screens;
#[cfg(any(test, feature = "desktop"))]
pub(crate) use surface::CLASS_PREFIX;
use surface::Desktop;

/// Posted by [`Remote::show_on_screen`]: what should show waits in the
/// slot.
const WM_ON_SCREEN: u32 = WM_APP + 7;
/// Posted by a display window that heard its monitor's DPI change, and
/// again for a display change heard while the display was busy: the
/// monitors are read again.
const WM_ON_SCREEN_SCREENS: u32 = WM_APP + 8;

/// What the runtime and the message thread share of the display.
#[derive(Default)]
pub(crate) struct Shared {
    /// What should show, not yet taken by the thread: while it is there, a
    /// post is on its way.
    slot: Mutex<Option<Option<Wanted>>>,
    /// How many of the display's windows exist, and whether its foreground
    /// hook does: for the tests.
    windows: AtomicUsize,
    hooked: AtomicBool,
}

impl Remote {
    /// Shows `wanted` on every monitor, or nothing: the thread takes the
    /// latest when it gets to it, so what is given meanwhile replaces this,
    /// and one post is on its way at most.
    ///
    /// # Errors
    /// The window is gone ([`io::ErrorKind::NotConnected`]), or Windows
    /// refused the post; nothing is kept then, and the next show posts
    /// again.
    pub fn show_on_screen(&self, wanted: Option<Wanted>) -> io::Result<()> {
        let mut slot = self
            .on_screen()
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if slot.replace(wanted).is_some() {
            return Ok(());
        }
        self.post(WM_ON_SCREEN, 0, 0).inspect_err(|_| *slot = None)
    }

    /// How many display windows exist, and whether the foreground hook
    /// does.
    #[cfg(test)]
    pub(crate) fn on_screen_exists(&self) -> (usize, bool) {
        let shared = self.on_screen();
        (
            shared.windows.load(Ordering::Acquire),
            shared.hooked.load(Ordering::Acquire),
        )
    }
}

impl Shows for Remote {
    fn show(&self, wanted: Option<Wanted>) -> io::Result<()> {
        self.show_on_screen(wanted)
    }
}

thread_local! {
    /// The display as the thread holds it: taken out while it is used.
    static STATE: RefCell<State> = RefCell::new(State::default());
    /// Whether it is in use further up this thread's stack.
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

/// What shows, and the windows that show it.
#[derive(Default)]
struct State {
    placed: Placed,
    desktop: Desktop,
}

/// What the message window answers for the display; `None` for any other
/// message, and for a display change, which the screens hear too.
pub(crate) fn answer(hwnd: HWND, message: u32) -> Option<LRESULT> {
    match message {
        WM_ON_SCREEN => {
            with_state(hwnd, WM_ON_SCREEN, |state| {
                if let Some(wanted) = take_wanted() {
                    state
                        .placed
                        .show(wanted, screens::monitors, &mut state.desktop);
                }
            });
            Some(0)
        }
        WM_ON_SCREEN_SCREENS => {
            screens_changed(hwnd);
            // The layout follows a DPI change the message window did not
            // hear itself.
            Some(screens::answer(WM_DPICHANGED).unwrap_or(0))
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            screens_changed(hwnd);
            None
        }
        _ => None,
    }
}

/// The message window is going: every display window and the hook go
/// first. Windows destroys owned windows with their owner, should this be
/// skipped.
pub(crate) fn end(hwnd: HWND) {
    with_state(hwnd, 0, |state| {
        state.placed.show(None, || None, &mut state.desktop);
    });
    surface::unregister_class();
}

/// Drops what waits in the slot once the window is gone: no message will
/// take it, and the next show is told the window is gone.
pub(crate) fn forget(remote: &Remote) {
    *remote
        .on_screen()
        .slot
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
}

/// The monitors are read again while something shows.
fn screens_changed(hwnd: HWND) {
    with_state(hwnd, WM_ON_SCREEN_SCREENS, |state| {
        state
            .placed
            .screens_changed(screens::monitors, &mut state.desktop);
    });
}

/// What the runtime last gave, if it is waiting.
fn take_wanted() -> Option<Option<Wanted>> {
    let mut taken = None;
    Remote::on_thread(|remote| {
        taken = remote
            .on_screen()
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    });
    taken
}

/// Runs `with` on the display's state, taken out so nothing Windows sends
/// meanwhile finds it borrowed; when it is in use further up the stack,
/// `again` (if any) is posted to the message window instead, and handled
/// once that use is done. What exists is then told to the tests' counts.
fn with_state(hwnd: HWND, again: u32, with: impl FnOnce(&mut State)) {
    if BUSY.replace(true) {
        if again != 0 {
            post(hwnd, again);
        }
        return;
    }
    let mut state = STATE.take();
    state.desktop.owner = hwnd;
    with(&mut state);
    let (windows, hooked) = state.desktop.exists();
    STATE.set(state);
    BUSY.set(false);
    Remote::on_thread(|remote| {
        let shared = remote.on_screen();
        shared.windows.store(windows, Ordering::Release);
        shared.hooked.store(hooked, Ordering::Release);
    });
}

/// Posts `message` to the message window `hwnd`; one Windows refuses (its
/// queue is full) is logged, and the next change catches up.
#[allow(unsafe_code)]
fn post(hwnd: HWND, message: u32) {
    // SAFETY: `hwnd` is this thread's live message window; the message
    // carries no pointer.
    if unsafe { PostMessageW(hwnd, message, 0, 0) } == 0 {
        auto_clicker_core::log::line(format_args!(
            "auto-clicker: the on-screen display could not post to its thread: {}",
            io::Error::last_os_error()
        ));
    }
}

#[cfg(test)]
mod tests;
