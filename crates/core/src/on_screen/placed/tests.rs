use std::collections::BTreeSet;

use super::*;
use crate::badge::{Badge, Mark};
use crate::digits::{CLICKING, Label, RECORDING};

/// What the desktop was told, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Draw(usize, i32, i32, u32, u32),
    Remove(usize),
    OnTop(bool),
}

/// A desktop that refuses the screens in `refuses` and notes every call.
#[derive(Default)]
struct Fake {
    calls: Vec<Call>,
    refuses: BTreeSet<usize>,
}

impl Surfaces for Fake {
    fn draw(&mut self, screen: usize, drawing: &Drawing) -> bool {
        let picture = &drawing.picture;
        self.calls.push(Call::Draw(
            screen,
            drawing.left,
            drawing.top,
            picture.width,
            picture.height,
        ));
        !self.refuses.contains(&screen)
    }

    fn remove(&mut self, screen: usize) {
        self.calls.push(Call::Remove(screen));
    }

    fn keep_on_top(&mut self, on: bool) {
        self.calls.push(Call::OnTop(on));
    }
}

impl Fake {
    fn take(&mut self) -> Vec<Call> {
        std::mem::take(&mut self.calls)
    }
}

/// A monitor at (`left`, `top`), `width` by `height`, at `dpi`.
fn monitor((left, top): (i32, i32), (width, height): (i32, i32), dpi: u32) -> Monitor {
    Monitor {
        left,
        top,
        right: left + width,
        bottom: top + height,
        dpi,
    }
}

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

/// Two screens: a 1080p one at 100 %, and one at 150 % to its right.
fn two() -> Option<Vec<Monitor>> {
    Some(vec![
        monitor((0, 0), (1920, 1080), 96),
        monitor((1920, 0), (2880, 1620), 144),
    ])
}

fn unread() -> Option<Vec<Monitor>> {
    panic!("the monitors were read")
}

fn drawn(calls: &[Call]) -> Vec<usize> {
    calls
        .iter()
        .filter_map(|call| match call {
            Call::Draw(screen, ..) => Some(*screen),
            _ => None,
        })
        .collect()
}

#[test]
fn a_dpi_is_a_scale_in_120ths() {
    assert_eq!(scale_of(96), Some(120));
    assert_eq!(scale_of(120), Some(150));
    assert_eq!(scale_of(144), Some(180));
    assert_eq!(scale_of(192), Some(240));
    // Rounded to the nearest.
    assert_eq!(scale_of(97), Some(121));
    // A half rounds up: 98 DPI is 122.5.
    assert_eq!(scale_of(98), Some(123));
    assert_eq!(scale_of(0), None);
    assert_eq!(scale_of(u32::MAX), None);
}

#[test]
fn a_physical_size_is_a_logical_one_to_the_nearest() {
    assert_eq!(logical(2880, 180), Some(1920));
    // 976.59 at a scale of 123.
    assert_eq!(logical(1001, 123), Some(977));
    // 975.6: down.
    assert_eq!(logical(1000, 123), Some(976));
    assert_eq!(logical(i64::MAX, 120), None);
}

#[test]
fn the_countdown_is_centred_on_its_monitor_at_its_scale() {
    let at_100 = drawing(&countdown(5), &monitor((0, 0), (1920, 1080), 96)).unwrap();
    let (width, height) = (at_100.picture.width, at_100.picture.height);
    // A quarter of the height, and its padding.
    assert_eq!(height, 270 + 2 * 68);
    assert_eq!(
        (at_100.left, at_100.top),
        ((1920 - width as i32) / 2, (1080 - height as i32) / 2)
    );
    // The same logical screen at 150 %: half as large again, centred on
    // the monitor where it lies.
    let at_150 = drawing(&countdown(5), &monitor((1920, 0), (2880, 1620), 144)).unwrap();
    let picture = &at_150.picture;
    assert_eq!(picture.height, 609);
    assert!(
        picture.width.abs_diff(width * 3 / 2) <= 1,
        "{}",
        picture.width
    );
    assert_eq!(at_150.left, 1920 + (2880 - picture.width as i32) / 2);
    assert_eq!(at_150.top, (1620 - picture.height as i32) / 2);
    // A monitor below another: the same picture, centred on its own rows.
    let below = drawing(&countdown(5), &monitor((0, 1080), (1920, 1080), 96)).unwrap();
    assert_eq!((below.picture.width, below.picture.height), (width, height));
    assert_eq!((below.left, below.top), (at_100.left, 1080 + at_100.top));
    assert_eq!(
        picture.bytes.len(),
        (picture.width * picture.height * 4) as usize
    );
}

#[test]
fn the_badge_sits_in_its_monitors_corner_at_its_scale() {
    // Left of the primary monitor, at a negative origin, at 100 %.
    let left = monitor((-1920, -200), (1920, 1080), 96);
    // At 150 %: a badge of 60 pixels, 36 from the edges.
    let right = monitor((1920, 0), (2880, 1620), 144);
    for (corner, on_left, on_right) in [
        (Corner::TopLeft, (-1896, -176), (1956, 36)),
        (Corner::TopRight, (-64, -176), (4704, 36)),
        (Corner::BottomLeft, (-1896, 816), (1956, 1524)),
        (Corner::BottomRight, (-64, 816), (4704, 1524)),
    ] {
        let shown = drawing(&badge(corner), &left).unwrap();
        assert_eq!((shown.left, shown.top), on_left, "{corner:?}");
        assert_eq!((shown.picture.width, shown.picture.height), (40, 40));
        let shown = drawing(&badge(corner), &right).unwrap();
        assert_eq!((shown.left, shown.top), on_right, "{corner:?}");
        assert_eq!((shown.picture.width, shown.picture.height), (60, 60));
    }
    // At 98 DPI the margin is 24.6 pixels, to the nearest 25.
    let odd = drawing(&badge(Corner::TopLeft), &monitor((0, 0), (1920, 1080), 98)).unwrap();
    assert_eq!((odd.left, odd.top), (25, 25));
}

#[test]
fn a_monitor_past_the_bounds_shows_nothing_with_the_reason() {
    for (screen, missing) in [
        // No DPI, or no size.
        (monitor((0, 0), (1920, 1080), 0), Missing::Size),
        (monitor((0, 0), (0, 1080), 96), Missing::Size),
        // Too small for the badge and its margins.
        (monitor((0, 0), (80, 1080), 96), Missing::Size),
        // A scale whose badge is past its buffer's limit.
        (monitor((0, 0), (1920, 1080), 96 * 7), Missing::Buffer),
    ] {
        let drawn = drawing(&badge(Corner::TopLeft), &screen);
        assert_eq!(drawn.err(), Some(missing), "{screen:?}");
    }
    // Wider than any screen there is.
    let wide = Monitor {
        left: i32::MIN,
        top: 0,
        right: i32::MAX,
        bottom: 1080,
        dpi: 96,
    };
    assert_eq!(drawing(&countdown(5), &wide).err(), Some(Missing::Size));
}

#[test]
fn nothing_is_read_or_drawn_while_nothing_shows() {
    let (mut placed, mut fake) = (Placed::default(), Fake::default());
    placed.show(None, unread, &mut fake);
    placed.screens_changed(unread, &mut fake);
    assert!(drawn(&fake.take()).is_empty());
    assert!(placed.each().is_empty());
}

#[test]
fn a_show_draws_on_every_monitor_and_keeps_them_on_top() {
    let (mut placed, mut fake) = (Placed::default(), Fake::default());
    placed.show(Some(countdown(3)), two, &mut fake);
    let calls = fake.take();
    assert_eq!(drawn(&calls), [0, 1]);
    assert_eq!(calls.last(), Some(&Call::OnTop(true)));
    assert_eq!(placed.each(), [Each::Shown, Each::Shown]);
    // The same again draws nothing.
    placed.show(Some(countdown(3)), unread, &mut fake);
    assert!(fake.take().is_empty());
}

#[test]
fn a_tick_redraws_the_screens_that_show_and_retries_none() {
    let mut fake = Fake {
        refuses: BTreeSet::from([1]),
        ..Fake::default()
    };
    let mut placed = Placed::default();
    placed.show(Some(countdown(3)), two, &mut fake);
    assert_eq!(drawn(&fake.take()), [0, 1]);
    assert_eq!(
        placed.each(),
        [Each::Shown, Each::Missing(Missing::Refused)]
    );
    // The next second: only the screen that shows, and no monitor read.
    fake.refuses.clear();
    placed.show(Some(countdown(2)), unread, &mut fake);
    assert_eq!(drawn(&fake.take()), [0]);
    // The badge after the countdown is a new show: both again.
    placed.show(Some(badge(Corner::TopLeft)), two, &mut fake);
    assert_eq!(drawn(&fake.take()), [0, 1]);
    assert_eq!(placed.each(), [Each::Shown, Each::Shown]);
}

#[test]
fn nothing_shown_removes_every_window_and_stops_keeping_them_on_top() {
    let (mut placed, mut fake) = (Placed::default(), Fake::default());
    placed.show(Some(badge(Corner::TopRight)), two, &mut fake);
    fake.take();
    placed.show(None, unread, &mut fake);
    assert_eq!(
        fake.take(),
        [Call::Remove(0), Call::Remove(1), Call::OnTop(false)]
    );
    assert!(placed.each().is_empty());
    // The next show reads the monitors again.
    placed.show(Some(countdown(1)), two, &mut fake);
    assert_eq!(drawn(&fake.take()), [0, 1]);
}

#[test]
fn a_change_of_the_screens_draws_on_the_new_ones_and_removes_the_rest() {
    let (mut placed, mut fake) = (Placed::default(), Fake::default());
    let three = || {
        let mut three = two()?;
        three.push(monitor((-1280, 0), (1280, 1024), 96));
        Some(three)
    };
    placed.show(Some(badge(Corner::BottomLeft)), three, &mut fake);
    fake.take();
    // The same screens again: nothing to do.
    placed.screens_changed(three, &mut fake);
    assert!(fake.take().is_empty());
    // The primary monitor swapped: every monitor moved, and one went.
    let moved = || {
        Some(vec![
            monitor((-1920, 0), (1920, 1080), 96),
            monitor((0, 0), (2880, 1620), 144),
        ])
    };
    placed.screens_changed(moved, &mut fake);
    assert_eq!(
        fake.take(),
        [
            Call::Remove(2),
            Call::Draw(0, -1896, 1016, 40, 40),
            Call::Draw(1, 36, 1524, 60, 60),
            Call::OnTop(true),
        ]
    );
    assert_eq!(placed.each().len(), 2);
}

#[test]
fn a_screen_that_can_no_longer_show_loses_its_window() {
    let (mut placed, mut fake) = (Placed::default(), Fake::default());
    // Room for the countdown, not for the badge and its margins.
    let narrow = || Some(vec![monitor((0, 0), (80, 1080), 96)]);
    placed.show(Some(countdown(3)), narrow, &mut fake);
    assert_eq!(placed.each(), [Each::Shown]);
    fake.take();
    placed.show(Some(badge(Corner::TopLeft)), narrow, &mut fake);
    assert_eq!(fake.take(), [Call::Remove(0), Call::OnTop(false)]);
    assert_eq!(placed.each(), [Each::Missing(Missing::Size)]);
}

#[test]
fn past_the_most_monitors_a_layout_holds_the_rest_show_nothing() {
    let (mut placed, mut fake) = (Placed::default(), Fake::default());
    let many = || {
        let screens = (0..=MAX_OUTPUTS as i32).map(|n| monitor((n * 1920, 0), (1920, 1080), 96));
        Some(screens.collect())
    };
    placed.show(Some(countdown(3)), many, &mut fake);
    let calls = fake.take();
    assert_eq!(drawn(&calls).len(), MAX_OUTPUTS);
    // The one past the most never had a window to remove.
    assert!(!calls.contains(&Call::Remove(MAX_OUTPUTS)), "{calls:?}");
    assert_eq!(placed.each().last(), Some(&Each::Missing(Missing::TooMany)));
}

#[test]
fn unreadable_monitors_or_every_screen_refused_keep_nothing_on_top() {
    let (mut placed, mut fake) = (Placed::default(), Fake::default());
    placed.show(Some(countdown(3)), || None, &mut fake);
    assert_eq!(fake.take(), [Call::OnTop(false)]);
    // Read again at the next show of another kind.
    let mut fake = Fake {
        refuses: BTreeSet::from([0, 1]),
        ..Fake::default()
    };
    placed.show(Some(badge(Corner::TopLeft)), two, &mut fake);
    assert_eq!(fake.take().last(), Some(&Call::OnTop(false)));
}

#[test]
fn a_monitor_that_changes_alone_is_the_only_one_drawn_again() {
    let mut fake = Fake {
        refuses: BTreeSet::from([1]),
        ..Fake::default()
    };
    let mut placed = Placed::default();
    placed.show(Some(badge(Corner::TopLeft)), two, &mut fake);
    fake.take();
    fake.refuses.clear();
    // The first resizes: it alone is drawn again; the refused one waits.
    let first_resized = || {
        let mut screens = two()?;
        screens[0] = monitor((0, 0), (2560, 1440), 96);
        Some(screens)
    };
    placed.screens_changed(first_resized, &mut fake);
    assert_eq!(drawn(&fake.take()), [0]);
    assert_eq!(
        placed.each(),
        [Each::Shown, Each::Missing(Missing::Refused)]
    );
    // Its own change of DPI retries it, and leaves the first alone.
    let second_scaled = || {
        let mut screens = first_resized()?;
        screens[1].dpi = 192;
        Some(screens)
    };
    placed.screens_changed(second_scaled, &mut fake);
    assert_eq!(drawn(&fake.take()), [1]);
    assert_eq!(placed.each(), [Each::Shown, Each::Shown]);
}

#[test]
fn a_monitor_added_retries_one_that_could_not_show() {
    let mut fake = Fake {
        refuses: BTreeSet::from([1]),
        ..Fake::default()
    };
    let mut placed = Placed::default();
    placed.show(Some(badge(Corner::TopLeft)), two, &mut fake);
    fake.take();
    fake.refuses.clear();
    // The two stay as they were, and a third comes: all three are drawn.
    let three = || {
        let mut screens = two()?;
        screens.push(monitor((-1280, 0), (1280, 1024), 96));
        Some(screens)
    };
    placed.screens_changed(three, &mut fake);
    assert_eq!(drawn(&fake.take()), [0, 1, 2]);
    assert_eq!(placed.each(), [Each::Shown; 3]);
}

#[test]
fn a_screen_without_a_window_has_none_removed() {
    let mut fake = Fake {
        refuses: BTreeSet::from([1]),
        ..Fake::default()
    };
    let mut placed = Placed::default();
    placed.show(Some(badge(Corner::TopLeft)), two, &mut fake);
    fake.take();
    // The refused one goes: it had no window to take.
    let first = || Some(vec![monitor((0, 0), (1920, 1080), 96)]);
    placed.screens_changed(first, &mut fake);
    assert!(!fake.take().contains(&Call::Remove(1)));
    // Shown again, refused again, then nothing: only the shown one goes.
    placed.screens_changed(two, &mut fake);
    fake.take();
    placed.show(None, unread, &mut fake);
    assert_eq!(fake.take(), [Call::Remove(0), Call::OnTop(false)]);
}

#[test]
fn the_same_show_after_nothing_draws_again() {
    let (mut placed, mut fake) = (Placed::default(), Fake::default());
    placed.show(Some(badge(Corner::TopLeft)), two, &mut fake);
    placed.show(None, unread, &mut fake);
    fake.take();
    placed.show(Some(badge(Corner::TopLeft)), two, &mut fake);
    assert_eq!(drawn(&fake.take()), [0, 1]);
}
