//! The on-screen display's drawing, shared by every desktop (O01, M5's
//! WN11): what should show for a view, how large it is on a screen, and its
//! pixels. A Wayland compositor places each surface itself; on Windows the
//! program places a window on each monitor ([`placed`]).
//!
//! Nothing here touches a desktop: the backends show what this draws.

pub mod fit;
pub mod paint;
pub mod placed;

use std::io;

use tokio::sync::watch;

use crate::badge::{self, Badge, Mark};
use crate::config::Corner;
use crate::controller::View;
use crate::digits::{self, Label, Rgb};
use crate::log;

use fit::{Fit, Missing};

/// What should show on every screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// A tray start's countdown in the middle: the label, in the job's
    /// colour.
    Countdown { label: Label, colour: Rgb },
    /// A run's badge, in the corner.
    Badge { badge: Badge, corner: Corner },
}

impl Wanted {
    /// What it shows, in a word: the label, or the badge's mark.
    pub fn text(&self) -> &str {
        match self {
            Wanted::Countdown { label, .. } => label.text(),
            Wanted::Badge { badge, .. } => match badge.mark {
                Mark::Pointer => "pointer",
                Mark::Dot => "dot",
                Mark::Triangle => "triangle",
            },
        }
    }

    /// Whether `other` is the same kind of show: another second of the
    /// countdown is, the badge after the countdown is not.
    pub fn same_kind(&self, other: &Wanted) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    /// Its size and place on a screen `size` logical pixels large.
    pub fn fit(&self, size: (i32, i32)) -> Result<Fit, Missing> {
        match self {
            Wanted::Countdown { label, .. } => Fit::of(label, size),
            Wanted::Badge { corner, .. } => Fit::badge(*corner, size),
        }
    }

    /// Its pixels, in a buffer of `size`.
    pub fn paint(&self, size: Fit) -> paint::Picture {
        match self {
            Wanted::Countdown { label, colour } => paint::number(label, *colour, size),
            Wanted::Badge { badge, .. } => paint::badge(*badge, size),
        }
    }
}

/// What should show while `view` holds: a tray start's countdown in the
/// job's colour, or a run's badge in its corner, each while it is switched
/// on; nothing otherwise, a start waiting for its keys or its devices
/// included.
pub fn wanted(view: &View) -> Option<Wanted> {
    let on_screen = &view.on_screen;
    if let Some((seconds, colour)) = digits::countdown(view.activity) {
        return on_screen.countdown.then(|| Wanted::Countdown {
            label: Label::of(seconds),
            colour,
        });
    }
    let badge = badge::of(view.activity, on_screen)?;
    Some(Wanted::Badge {
        badge,
        corner: on_screen.corner,
    })
}

/// Where what should show goes, on a desktop whose display is shown
/// elsewhere: Windows' message thread.
pub trait Shows {
    /// Shows `wanted` from now on, or nothing; it never waits on the
    /// display.
    ///
    /// # Errors
    /// [`io::ErrorKind::NotConnected`] once it is gone for good; anything
    /// else is tried again at the next change. The display removes what it
    /// shows when it ends, so a hide that fails as the controller goes
    /// leaves nothing behind (O7).
    fn show(&self, wanted: Option<Wanted>) -> io::Result<()>;
}

/// Hands `display` what `views` says should show each time it changes,
/// until the controller or the display is gone; when the controller goes,
/// nothing shows (O7), whether this returns or is dropped with the
/// controller before it saw the views close. It only reads the views (O1),
/// sleeps while they do not change, and hands over nothing while nothing
/// should show and nothing did.
pub async fn follow(mut views: watch::Receiver<View>, display: impl Shows) {
    let mut shown = Shown {
        display,
        wanted: None,
    };
    loop {
        let now = wanted(&views.borrow_and_update());
        if now != shown.wanted && !hand_over(&shown.display, now, &mut shown.wanted) {
            // Gone for good: nothing is left to take a hide.
            shown.wanted = None;
            return;
        }
        if views.changed().await.is_err() {
            break;
        }
    }
}

/// What the display was handed last; it is handed nothing once the
/// follower ends, however it ends, if it showed something.
struct Shown<D: Shows> {
    display: D,
    wanted: Option<Wanted>,
}

impl<D: Shows> Drop for Shown<D> {
    fn drop(&mut self) {
        if self.wanted.is_some() {
            let _ = self.display.show(None);
        }
    }
}

/// Hands `now` to `display`, noting it in `shown` once it took it; `false`
/// once the display is gone for good.
fn hand_over(display: &impl Shows, now: Option<Wanted>, shown: &mut Option<Wanted>) -> bool {
    match display.show(now.clone()) {
        Ok(()) => *shown = now,
        Err(err) if err.kind() == io::ErrorKind::NotConnected => return false,
        // The next change tries again.
        Err(err) => log::line(format_args!(
            "auto-clicker: the on-screen display was not updated: {err}"
        )),
    }
    true
}

#[cfg(test)]
mod tests;
