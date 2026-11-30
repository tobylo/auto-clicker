use auto_clicker_core::hotkeys::Binding;
use auto_clicker_core::input::Key;

use super::*;
use crate::hotkeys::tests::rare;

const CTRL: u16 = 29;
const RIGHT_CTRL: u16 = 97;
const ALT: u16 = 56;
const SHIFT: u16 = 42;
const CHORD: [u16; 3] = [CTRL, ALT, SHIFT];

fn code(name: &str) -> u16 {
    Key::from_name(name).unwrap().code()
}

/// `rare`'s recording hotkey, Ctrl+Alt+Shift+F22, and F22's code.
fn recording() -> (Binding, u16) {
    let binding = rare().toggle_recording;
    (binding, binding.key().code())
}

fn down(codes: &[u16]) -> Vec<Option<(u16, bool)>> {
    codes.iter().map(|&code| Some((code, true))).collect()
}

fn up(codes: &[u16]) -> Vec<Option<(u16, bool)>> {
    codes.iter().map(|&code| Some((code, false))).collect()
}

/// Where the press goes when everything came in the hotkey's own tick.
fn same_tick(keys: &[Option<(u16, bool)>], binding: Binding) -> Spot {
    spot(keys, &vec![100; keys.len()], 100, binding)
}

#[test]
fn within_its_tick_the_press_goes_as_late_as_it_can_have_gone_down() {
    let (binding, f22) = recording();
    // An earlier tap of the chord without its key, then this one.
    let keys = [
        down(&CHORD),
        up(&CHORD),
        down(&CHORD),
        up(&[f22, SHIFT, ALT, CTRL]),
    ]
    .concat();
    assert_eq!(same_tick(&keys, binding), Spot::Insert(9));
    // Nothing came up yet: last.
    assert_eq!(same_tick(&down(&CHORD), binding), Spot::Insert(3));
    // Its key repeating while the thread was busy: the first repeat is it.
    let keys = [down(&CHORD), down(&[f22, f22])].concat();
    assert_eq!(same_tick(&keys, binding), Spot::Replace(3));
    // Nothing drained.
    assert_eq!(same_tick(&[], binding), Spot::Insert(0));
    // Its modifiers held since before the drain, which holds its key's
    // release and a later Ctrl: before the release.
    let keys = [up(&[f22, SHIFT, ALT, CTRL]), down(&[CTRL])].concat();
    assert_eq!(same_tick(&keys, binding), Spot::Insert(0));
    // A later chord in the same drain: the first.
    let keys = [
        down(&CHORD),
        up(&[f22, SHIFT, ALT, CTRL]),
        down(&CHORD),
        up(&CHORD),
    ]
    .concat();
    assert_eq!(same_tick(&keys, binding), Spot::Insert(3));
    // The right-hand Ctrl stands for Ctrl.
    let keys = [down(&[RIGHT_CTRL, ALT, SHIFT]), up(&[f22, RIGHT_CTRL])].concat();
    assert_eq!(same_tick(&keys, binding), Spot::Insert(3));
    // A modifier let go before its key: before that release.
    let keys = [
        down(&CHORD),
        up(&[CTRL, f22, ALT, SHIFT]),
        down(&[code("x")]),
    ]
    .concat();
    assert_eq!(same_tick(&keys, binding), Spot::Insert(3));
    // An earlier tap of its key alone is no repeat and no release of it.
    let keys = [down(&[f22]), up(&[f22]), down(&CHORD)].concat();
    assert_eq!(same_tick(&keys, binding), Spot::Insert(5));
    // One side of Ctrl let go while the other stays down: the chord holds,
    // and X typed then stays before the press.
    let x = code("x");
    let keys = [
        down(&[CTRL, RIGHT_CTRL, ALT, SHIFT]),
        up(&[CTRL]),
        down(&[x]),
        up(&[x, f22]),
    ]
    .concat();
    assert_eq!(same_tick(&keys, binding), Spot::Insert(7));
    // Its modifiers never all down together: last, as nothing tells.
    let keys = [down(&[CTRL]), up(&[CTRL]), down(&[ALT, SHIFT])].concat();
    assert_eq!(same_tick(&keys, binding), Spot::Insert(4));
}

#[test]
fn keys_typed_before_a_hotkey_without_modifiers_stay_before_it() {
    let f7 = Binding::parse("F7").unwrap();
    let x = code("x");
    let keys = [down(&[x]), up(&[x]), up(&[code("f7")])].concat();
    assert_eq!(same_tick(&keys, f7), Spot::Insert(2));
    // Holding a modifier the hotkey does not name changes nothing.
    let keys = [down(&[CTRL, x]), up(&[x, code("f7")])].concat();
    assert_eq!(same_tick(&keys, f7), Spot::Insert(3));
}

#[test]
fn what_came_in_another_tick_stays_on_its_side() {
    let (binding, f22) = recording();
    let x = code("x");
    // The chord, then X typed while holding it, all in an earlier tick:
    // X went down before the hotkey fired.
    let keys = [down(&CHORD), down(&[x]), up(&[x, f22])].concat();
    let times = [90, 90, 90, 90, 95, 100];
    assert_eq!(spot(&keys, &times, 100, binding), Spot::Insert(5));
    // In the same tick, X may have come after: the latest point is before
    // F22's release.
    assert_eq!(same_tick(&keys, binding), Spot::Insert(5));
    // X in a later tick goes after the press, whatever the order.
    let times = [90, 90, 90, 110, 110, 110];
    assert_eq!(spot(&keys, &times, 100, binding), Spot::Insert(3));
    // Everything before the hotkey's tick, the chord still down: last.
    let times = [90; 6];
    let keys = [down(&CHORD), down(&[x]), up(&[x]), down(&[x])].concat();
    assert_eq!(spot(&keys, &times, 100, binding), Spot::Insert(6));
    // The tick count wraps after 49.7 days: just past the wrap is later.
    let keys = [down(&CHORD), up(&[f22])].concat();
    let times = [u32::MAX - 5, u32::MAX - 5, u32::MAX - 5, 3];
    assert_eq!(spot(&keys, &times, u32::MAX, binding), Spot::Insert(3));
}
