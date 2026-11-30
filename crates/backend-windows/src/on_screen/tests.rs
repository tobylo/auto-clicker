//! The display's slot, and the display itself on a desktop: in the WN01 VM
//! and on the PC (`#[ignore]`d), from the dev box:
//!
//! ```text
//! scripts/windows-vm/vm run --timeout 900 --workdir 'C:\work\<dir>' -- cargo test --locked -p auto-clicker-backend-windows on_screen -- --ignored --test-threads=1 --nocapture --skip a_screen_change
//! ```

use std::thread::sleep;
use std::time::{Duration, Instant};

use auto_clicker_core::badge::{Badge, Mark};
use auto_clicker_core::config::Corner;
use auto_clicker_core::digits::{CLICKING, Label, RECORDING};
use auto_clicker_core::on_screen::placed::{self, Drawing, Monitor};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    WM_NULL, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

use super::*;
use crate::desktop::{
    self, Area, Button, DisplayMode, DisplayWindow, Point, Process, Under, colour_at,
    display_sizes, display_windows, gdi_objects, screen_size,
};
use crate::dpi::become_per_monitor_aware;
use crate::message_thread::tests::{ARRIVAL, JOIN, started};

/// F13's scan code: a key no program acts on.
const F13: u16 = 0x64;

fn countdown(seconds: u64) -> Wanted {
    Wanted::Countdown {
        label: Label::of(seconds),
        colour: CLICKING,
    }
}

fn badge(corner: Corner) -> Wanted {
    Wanted::Badge {
        badge: Badge {
            mark: Mark::Dot,
            tile: RECORDING,
        },
        corner,
    }
}

#[test]
fn what_waits_in_the_slot_is_replaced_nothing_included_and_goes_with_the_window() {
    let (thread, _received) = started();
    let remote = thread.remote();
    let slot = &remote.on_screen().slot;
    // Filled with no post really on its way: the window's end empties it.
    slot.fill_on_its_way(Some(countdown(3)));
    thread.quit_and_join(JOIN).unwrap();
    assert!(!slot.waiting());
    // Something waiting is taken in time: the next only replaces it and
    // posts nothing, which here, to a window that is gone, would fail.
    // Nothing to show is content too.
    slot.fill(Some(countdown(3)));
    remote.show_on_screen(None).unwrap();
    assert_eq!(slot.take(), Some(None));
    slot.fill(None);
    remote.show_on_screen(Some(countdown(2))).unwrap();
    assert_eq!(slot.take(), Some(Some(countdown(2))));
    // With nothing waiting it posts, which fails on a gone window and keeps
    // nothing, so the next one says so too.
    for wanted in [None, Some(badge(Corner::TopLeft))] {
        let err = remote.show_on_screen(wanted).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotConnected);
        assert!(!slot.waiting());
    }
}

/// Waits for `ready`, at most [`ARRIVAL`].
fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + ARRIVAL;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what} within {ARRIVAL:?}");
        sleep(Duration::from_millis(20));
    }
}

/// The monitors, in physical pixels.
fn monitors() -> Vec<Monitor> {
    // Set once per process; a second test setting it again is refused.
    let _ = become_per_monitor_aware();
    screens::monitors().unwrap()
}

/// The primary monitor's area: the one at the virtual desktop's origin.
fn primary(monitors: &[Monitor]) -> (Area, &Monitor) {
    let primary = monitors
        .iter()
        .find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0)
        .unwrap();
    let area = Area {
        left: primary.left,
        top: primary.top,
        right: primary.right,
        bottom: primary.bottom,
    };
    (area, primary)
}

fn area_of(drawing: &Drawing) -> Area {
    let (width, height) = size(drawing);
    Area {
        left: drawing.left,
        top: drawing.top,
        right: drawing.left + width,
        bottom: drawing.top + height,
    }
}

fn size(drawing: &Drawing) -> (i32, i32) {
    let picture = &drawing.picture;
    (
        i32::try_from(picture.width).unwrap(),
        i32::try_from(picture.height).unwrap(),
    )
}

/// Waits until the display's windows are `wanted` on `monitors`, each
/// where core places it; returns them.
fn shows(wanted: &Wanted, monitors: &[Monitor]) -> Vec<DisplayWindow> {
    let mut expected: Vec<Area> = monitors
        .iter()
        .map(|monitor| area_of(&placed::drawing(wanted, monitor).unwrap()))
        .collect();
    expected.sort_by_key(|area| (area.left, area.top));
    until(&format!("{} on every monitor", wanted.text()), || {
        let windows = display_windows(Process::this());
        let mut areas: Vec<Area> = windows.iter().filter_map(|w| w.area()).collect();
        areas.sort_by_key(|area| (area.left, area.top));
        (areas == expected).then_some(windows)
    })
}

/// Waits until the thread says `expected` windows and hook exist: it
/// tells once the work in hand is done, after the windows show.
fn exist(remote: &Remote, expected: (usize, bool)) {
    until(&format!("{expected:?} existing"), || {
        (remote.on_screen_exists() == expected).then_some(())
    });
}

/// A pixel of `drawing` inside its opaque colour (not the mark's white),
/// with the same colour two pixels around it, so an injected click that
/// lands a pixel off (absolute moves are rounded) still lands on it; and
/// its colour.
fn opaque(drawing: &Drawing) -> (Point, (u8, u8, u8)) {
    let picture = &drawing.picture;
    let (width, height) = size(drawing);
    let pixel = |x: i32, y: i32| {
        let place = usize::try_from(y * width + x).ok()?;
        picture.bytes.as_chunks::<4>().0.get(place).copied()
    };
    let inside = |x: i32, y: i32| {
        let here = pixel(x, y)?;
        let solid = here[3] == u8::MAX && here[..3] != [u8::MAX; 3];
        let around = [(-2, 0), (2, 0), (0, -2), (0, 2)];
        let same = around
            .iter()
            .all(|(dx, dy)| pixel(x + dx, y + dy) == Some(here));
        (solid && same).then_some(here)
    };
    let (x, y, here) = (2..height - 2)
        .flat_map(|y| (2..width - 2).map(move |x| (x, y)))
        .find_map(|(x, y)| inside(x, y).map(|here| (x, y, here)))
        .unwrap();
    let at = Point {
        x: drawing.left + x,
        y: drawing.top + y,
    };
    (at, (here[2], here[1], here[0]))
}

/// Brings `under` in front by a click at `at`, away from the display.
fn bring_in_front(under: &Under, at: Point) {
    desktop::click(at, Button::Left).unwrap();
    until("the window under in front", || {
        under.in_front().then_some(())
    });
}

#[test]
#[ignore = "shows the display over a window of the test's own and clicks and types into it: run in the WN01 VM through `vm run`"]
fn the_display_shows_on_every_monitor_over_a_window_that_keeps_its_input() {
    let monitors = monitors();
    let (area, main) = primary(&monitors);
    let under = Under::open(area, false).unwrap();
    bring_in_front(
        &under,
        Point {
            x: area.right - 200,
            y: area.top + 200,
        },
    );
    let (thread, _received) = started();
    let remote = thread.remote();
    assert_eq!(remote.on_screen_exists(), (0, false));
    for wanted in [
        countdown(5),
        countdown(4),
        badge(Corner::TopLeft),
        badge(Corner::BottomRight),
    ] {
        remote.show_on_screen(Some(wanted.clone())).unwrap();
        let windows = shows(&wanted, &monitors);
        exist(&remote, (monitors.len(), true));
        let style =
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        for window in &windows {
            assert_eq!(window.ex_style() & style, style, "{window:?}");
            assert!(!window.in_front());
        }
        // On the screen, on an opaque pixel of the primary monitor's.
        let (at, colour) = opaque(&placed::drawing(&wanted, main).unwrap());
        until(&format!("{} on the screen", wanted.text()), || {
            (colour_at(at) == Some(colour)).then_some(())
        });
        // A click on that pixel and a key go to the window under it.
        let (clicks, keys, _) = Under::got();
        desktop::click(at, Button::Left).unwrap();
        desktop::keys(&[(F13, true), (F13, false)]).unwrap();
        let (_, _, last) = until("the click and the key under the display", || {
            let got = Under::got();
            (got.0 > clicks && got.1 > keys).then_some(got)
        });
        let inside = Point {
            x: at.x - area.left,
            y: at.y - area.top,
        };
        let last = last.unwrap();
        let off = (last.x - inside.x).abs().max((last.y - inside.y).abs());
        assert!(off <= 1, "the click at {last:?}, sent to {inside:?}");
        assert!(under.in_front(), "{}", wanted.text());
    }
    remote.show_on_screen(None).unwrap();
    until("no display window", || {
        display_windows(Process::this()).is_empty().then_some(())
    });
    exist(&remote, (0, false));
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "activates a topmost window of the test's own over the display: run in the WN01 VM through `vm run`"]
fn a_topmost_window_activated_later_is_covered_again_without_taking_its_focus() {
    let monitors = monitors();
    let (area, _) = primary(&monitors);
    let (thread, _received) = started();
    let remote = thread.remote();
    let wanted = badge(Corner::TopLeft);
    remote.show_on_screen(Some(wanted.clone())).unwrap();
    shows(&wanted, &monitors);
    // Topmost and activated after the display showed: it goes above it,
    // until its activation puts the display on top again.
    let under = Under::open(area, true).unwrap();
    bring_in_front(
        &under,
        Point {
            x: area.right - 200,
            y: area.bottom - 200,
        },
    );
    until("the display above the window activated later", || {
        let windows = display_windows(Process::this());
        let all = windows.len() == monitors.len();
        (all && windows.iter().all(|w| w.above(&under))).then_some(())
    });
    assert!(under.in_front());
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "shows the display on the desktop: run in the WN01 VM through `vm run`"]
fn a_hide_whose_post_windows_refused_is_taken_after_the_next_message() {
    let monitors = monitors();
    let (thread, _received) = started();
    let remote = thread.remote();
    let wanted = badge(Corner::TopRight);
    remote.show_on_screen(Some(wanted.clone())).unwrap();
    shows(&wanted, &monitors);
    // The stop's hide, left in the slot as a refused post leaves it; any
    // other message then wakes the thread, as a full queue's would.
    remote.on_screen().slot.fill(None);
    remote.post(WM_NULL, 0, 0).unwrap();
    until("no display window", || {
        display_windows(Process::this()).is_empty().then_some(())
    });
    exist(&remote, (0, false));
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "shows the display on the desktop: run in the WN01 VM through `vm run`"]
fn a_countdown_that_ticks_keeps_no_drawing_behind() {
    let monitors = monitors();
    let (thread, _received) = started();
    let remote = thread.remote();
    // Counted as shown first, so the count of none that follows is the
    // hide's.
    let hidden = |remote: &Remote| {
        exist(remote, (monitors.len(), true));
        remote.show_on_screen(None).unwrap();
        exist(remote, (0, false));
    };
    // Once shown and hidden, so what Windows keeps for the first is held.
    remote.show_on_screen(Some(countdown(5))).unwrap();
    shows(&countdown(5), &monitors);
    hidden(&remote);
    let before = gdi_objects();
    for seconds in (1..60).rev() {
        remote.show_on_screen(Some(countdown(seconds))).unwrap();
        // Taken, so the next is drawn too rather than replacing it.
        until("the tick taken", || {
            (!remote.on_screen().slot.waiting()).then_some(())
        });
    }
    hidden(&remote);
    let after = gdi_objects();
    assert!(after <= before + 4, "{before} GDI objects, then {after}");
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "shows the display on the desktop: run in the WN01 VM through `vm run`"]
fn the_threads_end_while_it_shows_leaves_no_window() {
    let monitors = monitors();
    let (thread, _received) = started();
    let remote = thread.remote();
    let wanted = badge(Corner::BottomLeft);
    remote.show_on_screen(Some(wanted.clone())).unwrap();
    shows(&wanted, &monitors);
    thread.quit_and_join(JOIN).unwrap();
    assert!(display_windows(Process::this()).is_empty());
    assert_eq!(remote.on_screen_exists(), (0, false));
}

#[test]
#[ignore = "changes the display mode while the display shows and puts it back: run on the PC through `pc run`, since the VM's adapter offers one size"]
fn a_screen_change_while_it_shows_draws_on_the_new_screens() {
    let before = monitors();
    let (thread, _received) = started();
    let remote = thread.remote();
    let wanted = countdown(5);
    remote.show_on_screen(Some(wanted.clone())).unwrap();
    shows(&wanted, &before);
    let now = screen_size();
    let now = (u32::try_from(now.0).unwrap(), u32::try_from(now.1).unwrap());
    let other = display_sizes()
        .into_iter()
        .find(|&size| size != now && size.0 >= 800)
        .expect("the adapter offers another size");
    let mode = DisplayMode::set(other.0, other.1).unwrap();
    let changed = until("the new monitors", || {
        let now = screens::monitors()?;
        (now != before).then_some(now)
    });
    shows(&wanted, &changed);
    mode.restore().unwrap();
    shows(&wanted, &before);
    println!("monitors: {before:?}, then {changed:?}");
    thread.quit_and_join(JOIN).unwrap();
}
