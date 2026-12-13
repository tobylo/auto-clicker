use auto_clicker_core::on_screen::placed::Monitor;

use super::*;
use crate::screens::screens_of;

const SHOWING: u32 = CURSOR_SHOWING;

/// The primary monitor at 100 %, and one left of and above it at 125 %.
fn left_of_the_primary() -> Screens {
    let monitor = |[left, top, right, bottom]: [i32; 4], dpi| Monitor {
        left,
        top,
        right,
        bottom,
        dpi,
    };
    screens_of(&[
        monitor([0, 0, 1920, 1080], 96),
        monitor([-1280, -200, 0, 824], 120),
    ])
    .unwrap()
}

fn point(x: u32, y: u32) -> Point {
    Point { x, y }
}

#[test]
fn a_position_is_counted_from_the_virtual_desktops_corner() {
    let screens = left_of_the_primary();
    assert_eq!(screens.corner, (-1280, -200));
    let cases = [
        // The left monitor's corner, and a point on it.
        ((-1280, -200), Some(point(0, 0))),
        ((-640, 300), Some(point(640, 500))),
        // The primary's corner and its last pixel.
        ((0, 0), Some(point(1280, 200))),
        ((1919, 1079), Some(point(3199, 1279))),
        // Left of or above the corner: off the screens.
        ((-1281, 0), None),
        ((0, -201), None),
    ];
    for (at, expected) in cases {
        let placed = place(SHOWING, at, &screens, 0).shown();
        assert_eq!(
            placed.as_ref().map(|placed| placed.point),
            expected,
            "{at:?}"
        );
        if let Some(placed) = placed {
            assert!(placed.on.holds(placed.point), "{at:?} lies on the screens");
            assert!(Arc::ptr_eq(&placed.on, &screens.layout));
        }
    }
    // Below the left monitor, where no monitor is: placed, and the recorder
    // drops it, since the layout does not hold it.
    let gap = place(SHOWING, (-640, 900), &screens, 0).shown().unwrap();
    assert!(!gap.on.holds(gap.point));
}

#[test]
fn a_hidden_or_suppressed_pointer_has_no_position() {
    let screens = left_of_the_primary();
    let cases = [
        (0, false),
        (CURSOR_SHOWING, true),
        (CURSOR_SUPPRESSED, false),
        (CURSOR_SHOWING | CURSOR_SUPPRESSED, false),
    ];
    for (flags, has) in cases {
        assert_eq!(shown(flags), has, "{flags:#x}");
        let read = place(flags, (0, 0), &screens, 0);
        assert_eq!(matches!(read, Read::Shown(_)), has, "{flags:#x}");
        assert_eq!(matches!(read, Read::Hidden), !has, "{flags:#x}");
    }
}

#[test]
fn a_point_past_what_a_position_counts_is_off_the_screens() {
    assert_eq!(
        from_corner((i32::MAX, 0), (i32::MIN, 0)),
        Some(point(u32::MAX, 0))
    );
    assert_eq!(from_corner((i32::MIN, 0), (i32::MAX, 0)), None);
}

#[test]
fn a_messages_place_is_two_signed_halves() {
    assert_eq!(unpack(0x0064_00C8), (200, 100));
    // Left of and above the primary monitor.
    assert_eq!(unpack(0xFF38_FB00), (-1280, -200));
}

#[test]
fn a_shown_pointer_off_the_corner_is_unplaced_not_hidden() {
    let screens = left_of_the_primary();
    assert!(matches!(
        place(SHOWING, (-1281, 0), &screens, 0),
        Read::Unplaced
    ));
}

#[test]
fn a_hidden_pointer_needs_no_screens_and_a_shown_one_does() {
    let screens = left_of_the_primary();
    assert!(matches!(classify(Some(0), (0, 0), None, 0), Read::Hidden));
    assert!(matches!(
        classify(Some(CURSOR_SHOWING | CURSOR_SUPPRESSED), (0, 0), None, 0),
        Read::Hidden
    ));
    assert!(matches!(
        classify(Some(SHOWING), (0, 0), None, 0),
        Read::Unplaced
    ));
    assert!(matches!(
        classify(None, (0, 0), Some(&screens), 0),
        Read::Unplaced
    ));
    assert!(matches!(
        classify(Some(SHOWING), (0, 0), Some(&screens), 3),
        Read::Shown(Placed { notice: 3, .. })
    ));
}
