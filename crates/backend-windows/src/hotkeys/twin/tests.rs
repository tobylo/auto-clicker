use super::*;

const ENTER: u16 = 28;
const KP_ENTER: u16 = 96;
const HOME: u16 = 102;
const KP7: u16 = 71;
const A: u16 = 30;

fn delivered(bound: u16, set_off_by: &[u16], since: u32) -> Delivered {
    Delivered {
        bound,
        set_off_by: set_off_by.to_vec(),
        since,
    }
}

fn key(code: u16, down: bool, tick: u32) -> KeyEvent {
    KeyEvent { code, down, tick }
}

fn after_enter(since: u32) -> Twins {
    let mut twins = Twins::default();
    twins.expect(delivered(ENTER, &[ENTER, KP_ENTER], since));
    twins
}

/// Each event's code as heard, through `twins`.
fn heard(twins: &mut Twins, events: &[(u16, bool, u32)]) -> Vec<u16> {
    events
        .iter()
        .map(|&(code, down, tick)| twins.hear(key(code, down, tick)))
        .collect()
}

#[test]
fn a_hotkey_only_its_own_key_sets_off_waits_for_nothing() {
    let mut twins = Twins::default();
    twins.expect(delivered(A, &[A], 5));
    assert_eq!(twins, Twins::default());
}

#[test]
fn the_other_key_is_heard_as_the_bound_one_until_it_comes_up() {
    let mut twins = after_enter(100);
    let events = [
        (A, true, 100),
        (KP_ENTER, true, 130),
        (A, false, 140),
        (KP_ENTER, false, 150),
        (KP_ENTER, true, 400),
    ];
    // Its repeat and release as Enter's, and only those; once up,
    // keypad Enter is itself.
    assert_eq!(heard(&mut twins, &events), [A, ENTER, A, ENTER, KP_ENTER]);
    assert!(twins.open.is_empty());
}

#[test]
fn the_bound_key_itself_settles_it_at_once() {
    let mut twins = after_enter(100);
    // In the hotkey's own tick.
    let events = [(ENTER, false, 100), (KP_ENTER, true, 130)];
    assert_eq!(heard(&mut twins, &events), [ENTER, KP_ENTER]);
    assert!(twins.open.is_empty());
}

#[test]
fn what_came_before_the_hotkey_is_itself() {
    // An earlier tap of keypad Enter, drained with the hotkey.
    let mut twins = after_enter(100);
    let events = [(KP_ENTER, true, 90), (KP_ENTER, false, 95)];
    assert_eq!(heard(&mut twins, &events), [KP_ENTER, KP_ENTER]);
    assert_eq!(twins, after_enter(100));
    // Across the tick count's wrap.
    let enter = delivered(ENTER, &[ENTER, KP_ENTER], 3);
    assert!(!enter.may_be(key(KP_ENTER, true, u32::MAX - 5)));
    let enter = delivered(ENTER, &[ENTER, KP_ENTER], u32::MAX - 5);
    assert!(enter.may_be(key(KP_ENTER, true, 3)));
}

#[test]
fn a_key_heard_down_before_the_hotkey_is_let_go_of_as_itself() {
    // Keypad Enter went down in an earlier tick; its release comes in
    // the hotkey's own tick, then the hotkey key's release.
    let mut twins = Twins::default();
    assert_eq!(twins.hear(key(KP_ENTER, true, 90)), KP_ENTER);
    twins.expect(delivered(ENTER, &[ENTER, KP_ENTER], 100));
    let events = [(KP_ENTER, false, 100), (ENTER, false, 120)];
    assert_eq!(heard(&mut twins, &events), [KP_ENTER, ENTER]);
    assert_eq!(twins, Twins::default());
}

#[test]
fn another_hotkey_in_between_leaves_the_first_ones_key_known() {
    // Home's hotkey from keypad 7, then Enter's, while keypad 7 is held.
    let mut twins = Twins::default();
    twins.expect(delivered(HOME, &[HOME, KP7], 100));
    assert_eq!(twins.hear(key(KP7, true, 130)), HOME);
    twins.expect(delivered(ENTER, &[ENTER, KP_ENTER], 200));
    twins.expect(delivered(A, &[A], 210));
    let events = [(KP7, true, 230), (KP7, false, 250), (ENTER, false, 260)];
    assert_eq!(heard(&mut twins, &events), [HOME, HOME, ENTER]);
    assert_eq!(twins, Twins::default());
    // Before its key is known, too.
    twins.expect(delivered(HOME, &[HOME, KP7], 300));
    twins.expect(delivered(ENTER, &[ENTER, KP_ENTER], 310));
    let events = [(KP7, false, 320), (KP_ENTER, false, 330), (KP7, true, 400)];
    assert_eq!(heard(&mut twins, &events), [HOME, ENTER, KP7]);
}

#[test]
fn a_key_known_down_for_one_hotkey_stays_its_own_while_another_waits() {
    // Enter's hotkey from keypad Enter; then keypad Enter's from Enter,
    // while keypad Enter is still held.
    let mut twins = Twins::default();
    twins.expect(delivered(ENTER, &[ENTER, KP_ENTER], 100));
    assert_eq!(twins.hear(key(KP_ENTER, true, 130)), ENTER);
    twins.expect(delivered(KP_ENTER, &[KP_ENTER, ENTER], 200));
    let events = [
        (KP_ENTER, true, 230),
        (KP_ENTER, false, 250),
        (ENTER, false, 260),
    ];
    assert_eq!(heard(&mut twins, &events), [ENTER, ENTER, KP_ENTER]);
    assert_eq!(twins, Twins::default());
}

#[test]
fn a_hotkey_on_the_same_key_again_leaves_the_first_ones_key_known() {
    // Home's hotkey from keypad 7, known; Home's again, delivered while
    // keypad 7's repeat and release from before it are still queued.
    let mut twins = Twins::default();
    twins.expect(delivered(HOME, &[HOME, KP7], 100));
    assert_eq!(twins.hear(key(KP7, true, 130)), HOME);
    twins.expect(delivered(HOME, &[HOME, KP7], 500));
    let events = [(KP7, true, 150), (KP7, false, 170), (HOME, false, 520)];
    assert_eq!(heard(&mut twins, &events), [HOME, HOME, HOME]);
    assert_eq!(twins, Twins::default());
    // Two hotkeys bound to Enter: the second, from Enter, while keypad
    // Enter, known for the first, is held.
    twins.expect(delivered(ENTER, &[ENTER, KP_ENTER], 600));
    assert_eq!(twins.hear(key(KP_ENTER, true, 630)), ENTER);
    twins.expect(delivered(ENTER, &[ENTER, KP_ENTER], 700));
    let events = [
        (ENTER, false, 730),
        (KP_ENTER, true, 760),
        (KP_ENTER, false, 790),
    ];
    assert_eq!(heard(&mut twins, &events), [ENTER, ENTER, ENTER]);
    assert_eq!(twins, Twins::default());
}

#[test]
fn a_hotkey_whose_key_is_up_once_the_queue_is_heard_is_forgotten() {
    // Home's hotkey, whose release an earlier drain already heard, and
    // Enter's, still held.
    let mut twins = Twins::default();
    twins.expect(delivered(HOME, &[HOME, KP7], 100));
    twins.expect(delivered(ENTER, &[ENTER, KP_ENTER], 120));
    // Input queued after the keys were read: nothing is forgotten yet.
    let before = twins.clone();
    twins.settle(|bound| bound == ENTER, || false);
    assert_eq!(twins, before);
    // All held: the queue is not even asked.
    twins.settle(|_| true, || panic!("asked"));
    twins.settle(|bound| bound == ENTER, || true);
    // A later keypad 7 is itself; keypad Enter is still Enter's, and,
    // once known down, stays so though Enter reads up (main Enter let go).
    assert_eq!(twins.hear(key(KP_ENTER, true, 300)), ENTER);
    twins.settle(|_| false, || true);
    assert_eq!(twins.hear(key(KP7, true, 400)), KP7);
    assert_eq!(twins.hear(key(KP_ENTER, false, 410)), ENTER);
    assert!(twins.open.is_empty());
}
