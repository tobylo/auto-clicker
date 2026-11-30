//! The display where the program places a window on each monitor itself,
//! as on Windows (M5's WN11), rather than a compositor placing its surfaces.
//!
//! [`Placed`] keeps what shows and, for each monitor, whether its window
//! shows or why it does not, and tells the desktop's [`Surfaces`] what to
//! draw, move or remove. It holds no window itself:
//!
//! - **Only while something shows (O5).** Nothing shown removes every
//!   window and stops keeping them on top; while nothing shows, the
//!   monitors are not even read.
//! - **A tick only redraws (O3).** Another second of the countdown redraws
//!   the screens that show; one that could not show stays without it until
//!   the next show of another kind (the badge after the countdown), a
//!   monitor added or removed, which draws on all, or a change of its own
//!   rectangle or DPI, which draws on it alone.
//! - **Bounded (O8).** At most [`MAX_OUTPUTS`] monitors show; a size or a
//!   scale past [`fit`](super::fit)'s limits leaves that monitor without it.

use crate::log;
use crate::recording::MAX_OUTPUTS;

use super::Wanted;
use super::fit::{MARGIN, Missing, Place, WHOLE};
use super::paint::Picture;
use crate::config::Corner;

/// The DPI Windows calls 100 %.
pub const BASE_DPI: u32 = 96;

/// One monitor: its rectangle on the virtual desktop, in physical pixels,
/// and its effective DPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub dpi: u32,
}

/// A window's picture and where its top-left corner goes, in physical
/// pixels on the virtual desktop.
pub struct Drawing {
    pub left: i32,
    pub top: i32,
    pub picture: Picture,
}

/// What the desktop does with the display's windows, one per monitor by
/// its place in the list.
pub trait Surfaces {
    /// Shows `drawing` on the monitor `screen`: a new window, or the one it
    /// has, moved and drawn again, then put on top. `false` when the
    /// desktop refused (it says why); then no window is left for `screen`.
    fn draw(&mut self, screen: usize, drawing: &Drawing) -> bool;
    /// Removes the window of the monitor `screen`.
    fn remove(&mut self, screen: usize);
    /// Keeps the windows on top of windows activated later, or stops.
    fn keep_on_top(&mut self, on: bool);
}

/// One monitor's part of what shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Each {
    /// Its window shows.
    Shown,
    /// It shows nothing, for this reason, until the next show of another
    /// kind, a monitor added or removed, or a change of its own.
    Missing(Missing),
}

/// What the display shows, and on which monitors.
#[derive(Debug, Default)]
pub struct Placed {
    wanted: Option<Wanted>,
    /// The monitors as read for this show; empty while nothing shows.
    monitors: Vec<Monitor>,
    /// Each monitor's part, by its place in `monitors`.
    each: Vec<Each>,
}

impl Placed {
    /// Shows `wanted`, or nothing. A show of another kind than the one
    /// before (or the first) reads the `monitors` and draws on each; the
    /// next second of a countdown redraws only the screens that show.
    pub fn show(
        &mut self,
        wanted: Option<Wanted>,
        monitors: impl FnOnce() -> Option<Vec<Monitor>>,
        out: &mut impl Surfaces,
    ) {
        let Some(wanted) = wanted else {
            return self.clear(out);
        };
        let fresh = match &self.wanted {
            Some(shown) if *shown == wanted => return,
            Some(shown) => !shown.same_kind(&wanted),
            None => true,
        };
        self.wanted = Some(wanted);
        if fresh {
            self.monitors = read(monitors);
        }
        self.draw(|_, shown| fresh || shown, out);
    }

    /// The screens may have changed: while something shows, the monitors
    /// are read again. A monitor added or removed draws on each of them;
    /// otherwise only the monitors whose rectangle or DPI changed are
    /// drawn again (O3), and the others keep their part.
    pub fn screens_changed(
        &mut self,
        monitors: impl FnOnce() -> Option<Vec<Monitor>>,
        out: &mut impl Surfaces,
    ) {
        if self.wanted.is_none() {
            return;
        }
        let now = read(monitors);
        if now == self.monitors {
            return;
        }
        let was = std::mem::replace(&mut self.monitors, now);
        let counted = was.len() == self.monitors.len();
        let changed: Vec<bool> = self
            .monitors
            .iter()
            .zip(was.iter().map(Some).chain(std::iter::repeat(None)))
            .map(|(monitor, was)| !counted || was != Some(monitor))
            .collect();
        self.draw(|screen, _| changed[screen], out);
    }

    /// Each monitor's part, by its place.
    pub fn each(&self) -> &[Each] {
        &self.each
    }

    /// Removes every window: nothing shows.
    fn clear(&mut self, out: &mut impl Surfaces) {
        for (screen, each) in self.each.iter().enumerate() {
            if *each == Each::Shown {
                out.remove(screen);
            }
        }
        self.each.clear();
        self.monitors.clear();
        self.wanted = None;
        out.keep_on_top(false);
    }

    /// Draws what shows on each monitor that `pick` names, given its place
    /// and whether its window shows.
    fn draw(&mut self, pick: impl Fn(usize, bool) -> bool, out: &mut impl Surfaces) {
        let Some(wanted) = &self.wanted else {
            return;
        };
        // A monitor that went takes its window with it.
        let gone = self.each.iter().enumerate().skip(self.monitors.len());
        for (screen, _) in gone.filter(|(_, each)| **each == Each::Shown) {
            out.remove(screen);
        }
        // A new monitor's part is set below: every one is drawn when a
        // monitor is added.
        self.each
            .resize(self.monitors.len(), Each::Missing(Missing::Size));
        for (screen, monitor) in self.monitors.iter().enumerate() {
            let shown = self.each[screen] == Each::Shown;
            if pick(screen, shown) {
                self.each[screen] = draw_one(wanted, (screen, monitor), shown, out);
            }
        }
        out.keep_on_top(self.each.contains(&Each::Shown));
    }
}

/// Draws `wanted` on the `screen`th monitor, whose window is `shown` or
/// not; its part from now on.
fn draw_one(
    wanted: &Wanted,
    (screen, monitor): (usize, &Monitor),
    shown: bool,
    out: &mut impl Surfaces,
) -> Each {
    let drawn = if screen < MAX_OUTPUTS {
        drawing(wanted, monitor)
    } else {
        Err(Missing::TooMany)
    };
    let missing = match drawn {
        Ok(drawing) if out.draw(screen, &drawing) => return Each::Shown,
        Ok(_) => return Each::Missing(Missing::Refused),
        Err(missing) => missing,
    };
    if shown {
        out.remove(screen);
    }
    log::line(format_args!(
        "auto-clicker: the on-screen display does not show on screen {screen}: {missing}"
    ));
    Each::Missing(missing)
}

/// The monitors `monitors` reads, or none when it could not.
fn read(monitors: impl FnOnce() -> Option<Vec<Monitor>>) -> Vec<Monitor> {
    monitors().unwrap_or_else(|| {
        log::line(format_args!(
            "auto-clicker: the on-screen display could not read the monitors"
        ));
        Vec::new()
    })
}

/// A DPI's scale, in 120ths, to the nearest: 96 DPI is 120, 144 is 180.
pub fn scale_of(dpi: u32) -> Option<u32> {
    let scale = dpi.checked_mul(WHOLE)?.checked_add(BASE_DPI / 2)? / BASE_DPI;
    (scale > 0).then_some(scale)
}

/// `physical` pixels at `scale` 120ths, in logical pixels, to the nearest.
fn logical(physical: i64, scale: u32) -> Option<i32> {
    let scale = i64::from(scale);
    let logical = physical
        .checked_mul(i64::from(WHOLE))?
        .checked_add(scale / 2)?
        / scale;
    i32::try_from(logical).ok()
}

/// `wanted` on `monitor`: sized from its logical size, drawn at its scale,
/// and placed in its middle or in its corner.
pub fn drawing(wanted: &Wanted, monitor: &Monitor) -> Result<Drawing, Missing> {
    let scale = scale_of(monitor.dpi).ok_or(Missing::Size)?;
    let width = i64::from(monitor.right) - i64::from(monitor.left);
    let height = i64::from(monitor.bottom) - i64::from(monitor.top);
    let (Some(logical_width), Some(logical_height)) =
        (logical(width, scale), logical(height, scale))
    else {
        return Err(Missing::Size);
    };
    let fit = wanted.fit((logical_width, logical_height))?;
    let buffer = fit.buffer(scale)?;
    let (left, top) = origin(fit.place, monitor, (buffer.width, buffer.height), scale)?;
    Ok(Drawing {
        left,
        top,
        picture: wanted.paint(buffer),
    })
}

/// Where a picture `size` physical pixels large goes on `monitor` at
/// `scale`: centred, or [`MARGIN`] logical pixels from its corner's two
/// edges.
fn origin(
    place: Place,
    monitor: &Monitor,
    (width, height): (u32, u32),
    scale: u32,
) -> Result<(i32, i32), Missing> {
    let (left, top) = (i64::from(monitor.left), i64::from(monitor.top));
    let (right, bottom) = (i64::from(monitor.right), i64::from(monitor.bottom));
    let (width, height) = (i64::from(width), i64::from(height));
    // At most 24 x 2^32 / 120: no overflow in an i64.
    let margin = (i64::from(MARGIN) * i64::from(scale) + i64::from(WHOLE / 2)) / i64::from(WHOLE);
    let (x, y) = match place {
        Place::Middle => (
            left + (right - left - width) / 2,
            top + (bottom - top - height) / 2,
        ),
        Place::Corner(corner) => {
            let x = match corner {
                Corner::TopLeft | Corner::BottomLeft => left + margin,
                Corner::TopRight | Corner::BottomRight => right - margin - width,
            };
            let y = match corner {
                Corner::TopLeft | Corner::TopRight => top + margin,
                Corner::BottomLeft | Corner::BottomRight => bottom - margin - height,
            };
            (x, y)
        }
    };
    match (i32::try_from(x), i32::try_from(y)) {
        (Ok(x), Ok(y)) => Ok((x, y)),
        _ => Err(Missing::Size),
    }
}

#[cfg(test)]
mod tests;
