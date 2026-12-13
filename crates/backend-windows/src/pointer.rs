//! Where the pointer was, for a recording (M5 brief decision 10, WN09c):
//! the place each input message carries, in physical pixels (the thread is
//! per-monitor DPI aware), counted from the virtual desktop's top-left
//! corner, as the layout is ([`crate::screens`]), while `GetCursorInfo`
//! says the pointer shows.
//!
//! Measured in the WN01 VM (build 26300.9974): a message's place
//! (`GetMessagePos`, `MSG::pt`) is where the pointer was when Windows
//! posted it, before the event's own move, which Windows applies after;
//! so it is where the events before it left the pointer, however late the
//! thread handles it. `GetCursorInfo`'s place is where the pointer is when
//! asked: with the thread 50 ms behind, it had the event's own move and
//! later ones in it, so it gives only whether the pointer shows. A pointer
//! a window in front hides (a game holding it) reads without
//! `CURSOR_SHOWING`; one Windows stops drawing for touch or pen input reads
//! `CURSOR_SUPPRESSED`, as the VM's did after booting until a mouse moved.
//! Neither gives a position, as KWin gives none while a game holds the
//! pointer (#142), so those moves play as recorded. A clipped pointer is
//! where it is; one a game puts back in the middle after each move is in
//! the middle at every event.

use std::sync::Arc;

use auto_clicker_core::recording::{Layout, Point};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSOR_SUPPRESSED, CURSORINFO, GetCursorInfo, GetMessagePos,
};

use crate::dpi::per_monitor_aware;
use crate::screens::{self, Screens};

/// A position read, the screens it was placed on, and the display notices
/// read until then ([`screens::notices`]).
#[derive(Clone, Debug)]
pub(crate) struct Placed {
    pub(crate) point: Point,
    pub(crate) on: Arc<Layout>,
    pub(crate) notice: u64,
}

/// What a read of the pointer says.
#[derive(Clone, Debug)]
pub(crate) enum Read {
    /// It shows, here.
    Shown(Placed),
    /// Windows says it is hidden or suppressed.
    Hidden,
    /// It cannot be placed: Windows cannot say whether it shows, the
    /// screens are not known for the message's time, it is off their
    /// corner, or the thread is not per-monitor DPI aware.
    Unplaced,
}

impl Read {
    /// Where it shows, if it does.
    pub(crate) fn shown(self) -> Option<Placed> {
        match self {
            Read::Shown(placed) => Some(placed),
            Read::Hidden | Read::Unplaced => None,
        }
    }
}

/// The pointer at `at`, the place of a message posted at tick count
/// `posted`, on the screens the thread last read ([`screens::placing`]),
/// where the thread is per-monitor DPI aware: otherwise places would be in
/// scaled pixels.
pub(crate) fn read(at: (i32, i32), posted: u32) -> Read {
    let screens = per_monitor_aware()
        .then(|| screens::placing(posted))
        .flatten();
    classify(cursor_flags(), at, screens.as_ref(), screens::notices())
}

/// A read of the pointer's `flags` (`None` when Windows cannot say) at
/// `at`, on `screens` (`None` when they cannot be used), after `notice`
/// display notices. A hidden pointer needs no screens: only a shown one
/// is placed.
fn classify(flags: Option<u32>, at: (i32, i32), screens: Option<&Screens>, notice: u64) -> Read {
    let Some(flags) = flags else {
        return Read::Unplaced;
    };
    if !shown(flags) {
        return Read::Hidden;
    }
    let Some(screens) = screens else {
        return Read::Unplaced;
    };
    place(flags, at, screens, notice)
}

/// Where the pointer was when the message this thread took last was
/// posted, in screen coordinates.
#[allow(unsafe_code)]
pub(crate) fn message_place() -> (i32, i32) {
    // SAFETY: plain call.
    let packed = unsafe { GetMessagePos() };
    unpack(packed)
}

/// A message's place, as `GetMessagePos` packs it: each half a signed
/// 16-bit coordinate, x low.
fn unpack(packed: u32) -> (i32, i32) {
    let half = |bits: u32| {
        let [low, high, ..] = bits.to_le_bytes();
        i32::from(i16::from_le_bytes([low, high]))
    };
    (half(packed), half(packed >> 16))
}

/// A read of `flags` at `at`, on `screens`, after `notice` display
/// notices.
fn place(flags: u32, at: (i32, i32), screens: &Screens, notice: u64) -> Read {
    if !shown(flags) {
        return Read::Hidden;
    }
    let Some(point) = from_corner(at, screens.corner) else {
        return Read::Unplaced;
    };
    Read::Shown(Placed {
        point,
        on: Arc::clone(&screens.layout),
        notice,
    })
}

/// Whether the pointer's flags say Windows draws it.
fn shown(flags: u32) -> bool {
    flags & CURSOR_SHOWING != 0 && flags & CURSOR_SUPPRESSED == 0
}

/// `at`, in Windows' screen coordinates, counted from `corner`; `None` left
/// of or above it, or past what a point counts.
fn from_corner((x, y): (i32, i32), (left, top): (i32, i32)) -> Option<Point> {
    let from = |value: i32, origin: i32| u32::try_from(i64::from(value) - i64::from(origin)).ok();
    Some(Point {
        x: from(x, left)?,
        y: from(y, top)?,
    })
}

/// The pointer's flags; `None` when Windows cannot say (on another
/// desktop, say).
#[allow(unsafe_code)]
fn cursor_flags() -> Option<u32> {
    let mut info = CURSORINFO {
        cbSize: u32::try_from(size_of::<CURSORINFO>()).ok()?,
        ..CURSORINFO::default()
    };
    // SAFETY: `info` is live and writable, its size set.
    if unsafe { GetCursorInfo(&mut info) } == 0 {
        return None;
    }
    Some(info.flags)
}

#[cfg(test)]
mod tests;
