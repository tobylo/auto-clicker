//! Which key set off a hotkey Windows delivered, for the recording (WN09c).
//!
//! A hotkey on a key that shares its virtual key with a keypad key also
//! fires from that keypad key: keypad Enter sets off one on Enter, and with
//! NumLock off keypad 7 one on Home, the arrows, End, Page Up and Down,
//! Insert and Delete (measured in the WN01 VM, build 26300.9974). The
//! `WM_HOTKEY` does not say which went down, and raw input never shows the
//! press itself, only the key's repeats and its release, each as itself.
//! The recording hears the press as the bound key's, so it leaves that key
//! out until it comes up; the first event of one of the keys after the
//! hotkey says which it was, and if it was another, its events up to its
//! release are heard as the bound key's too.
//!
//! What is known lives with the recording ([`Twins`]), so it ends with it:
//! raw input reads the keyboard all through a recording, and a recording
//! after it starts knowing nothing. Each hotkey delivered keeps its own
//! entry until its key is known and up, so another hotkey in between
//! changes nothing of it. A key the recording heard go down is its own
//! until it comes up: its release is never taken for a hotkey's key.
//!
//! One case reads wrong: one of the other keys pressed afresh while the
//! hotkey's own key is still held, before that key repeats, is taken for
//! it; and so is one held since before the recording, let go of after the
//! hotkey.

/// What is known of the key that set off one hotkey delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Twin {
    /// One of `set_off_by` went down at tick count `since` or after,
    /// heard as `bound`; which one, its first event will say.
    Unseen {
        bound: u16,
        set_off_by: Vec<u16>,
        since: u32,
    },
    /// `key` went down for it, heard as `bound` until it comes up.
    Down { key: u16, bound: u16 },
}

impl Twin {
    fn bound(&self) -> u16 {
        match *self {
            Twin::Unseen { bound, .. } | Twin::Down { bound, .. } => bound,
        }
    }

    /// Whether an event of `code` at tick count `tick` is of this hotkey's
    /// key, `down` being the keys the recording heard go down.
    fn claims(&self, code: u16, tick: u32, down: &[u16]) -> bool {
        match self {
            Twin::Unseen {
                set_off_by, since, ..
            } => set_off_by.contains(&code) && !before(tick, *since) && !down.contains(&code),
            Twin::Down { key, .. } => *key == code,
        }
    }
}

/// What a recording knows of the keys that set off the hotkeys delivered
/// while it runs, and of the keys it heard go down.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Twins {
    /// One per hotkey whose key is not known, or is known and down.
    open: Vec<Twin>,
    /// The keys heard go down as themselves and not yet up.
    down: Vec<u16>,
}

impl Twins {
    /// A hotkey on `bound`, which the keys `set_off_by` set off, was
    /// delivered at tick count `since`: nothing is kept when only `bound`
    /// sets it off. What is known of earlier ones stays, on the same key
    /// too: each is settled by its own key's next event, and its events
    /// still queued from before this one are its own.
    pub(super) fn expect(&mut self, bound: u16, set_off_by: Vec<u16>, since: u32) {
        if set_off_by.iter().any(|&code| code != bound) {
            self.open.push(Twin::Unseen {
                bound,
                set_off_by,
                since,
            });
        }
    }

    /// What a key event of `code`, down or up, at tick count `tick`, is
    /// heard as.
    pub(super) fn hear(&mut self, code: u16, down: bool, tick: u32) -> u16 {
        // A key known to be down for one hotkey is that one's until it is up.
        let known = |twin: &Twin| matches!(twin, Twin::Down { key, .. } if *key == code);
        let claimed = self.open.iter().position(known).or_else(|| {
            self.open
                .iter()
                .position(|twin| twin.claims(code, tick, &self.down))
        });
        let Some(at) = claimed else {
            self.own(code, down);
            return code;
        };
        let bound = self.open.remove(at).bound();
        if code == bound {
            self.own(code, down);
        } else if down {
            self.open.push(Twin::Down { key: code, bound });
        }
        bound
    }

    /// `code` went down or up as itself.
    fn own(&mut self, code: u16, down: bool) {
        self.down.retain(|&held| held != code);
        if down {
            self.down.push(code);
        }
    }
}

/// Whether tick count `tick` is before `since`, across the count's wrap.
fn before(tick: u32, since: u32) -> bool {
    tick.wrapping_sub(since).cast_signed() < 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTER: u16 = 28;
    const KP_ENTER: u16 = 96;
    const HOME: u16 = 102;
    const KP7: u16 = 71;
    const A: u16 = 30;

    fn after_enter(since: u32) -> Twins {
        let mut twins = Twins::default();
        twins.expect(ENTER, vec![ENTER, KP_ENTER], since);
        twins
    }

    /// Each event's code as heard, through `twins`.
    fn heard(twins: &mut Twins, events: &[(u16, bool, u32)]) -> Vec<u16> {
        events
            .iter()
            .map(|&(code, down, tick)| twins.hear(code, down, tick))
            .collect()
    }

    #[test]
    fn a_hotkey_only_its_own_key_sets_off_waits_for_nothing() {
        let mut twins = Twins::default();
        twins.expect(A, vec![A], 5);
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
        assert!(before(u32::MAX - 5, 3));
        assert!(!before(3, u32::MAX - 5));
    }

    #[test]
    fn a_key_heard_down_before_the_hotkey_is_let_go_of_as_itself() {
        // Keypad Enter went down in an earlier tick; its release comes in
        // the hotkey's own tick, then the hotkey key's release.
        let mut twins = Twins::default();
        assert_eq!(twins.hear(KP_ENTER, true, 90), KP_ENTER);
        twins.expect(ENTER, vec![ENTER, KP_ENTER], 100);
        let events = [(KP_ENTER, false, 100), (ENTER, false, 120)];
        assert_eq!(heard(&mut twins, &events), [KP_ENTER, ENTER]);
        assert_eq!(twins, Twins::default());
    }

    #[test]
    fn another_hotkey_in_between_leaves_the_first_ones_key_known() {
        // Home's hotkey from keypad 7, then Enter's, while keypad 7 is held.
        let mut twins = Twins::default();
        twins.expect(HOME, vec![HOME, KP7], 100);
        assert_eq!(twins.hear(KP7, true, 130), HOME);
        twins.expect(ENTER, vec![ENTER, KP_ENTER], 200);
        twins.expect(A, vec![A], 210);
        let events = [(KP7, true, 230), (KP7, false, 250), (ENTER, false, 260)];
        assert_eq!(heard(&mut twins, &events), [HOME, HOME, ENTER]);
        assert_eq!(twins, Twins::default());
        // Before its key is known, too.
        twins.expect(HOME, vec![HOME, KP7], 300);
        twins.expect(ENTER, vec![ENTER, KP_ENTER], 310);
        let events = [(KP7, false, 320), (KP_ENTER, false, 330), (KP7, true, 400)];
        assert_eq!(heard(&mut twins, &events), [HOME, ENTER, KP7]);
    }

    #[test]
    fn a_key_known_down_for_one_hotkey_stays_its_own_while_another_waits() {
        // Enter's hotkey from keypad Enter; then keypad Enter's from Enter,
        // while keypad Enter is still held.
        let mut twins = Twins::default();
        twins.expect(ENTER, vec![ENTER, KP_ENTER], 100);
        assert_eq!(twins.hear(KP_ENTER, true, 130), ENTER);
        twins.expect(KP_ENTER, vec![KP_ENTER, ENTER], 200);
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
        twins.expect(HOME, vec![HOME, KP7], 100);
        assert_eq!(twins.hear(KP7, true, 130), HOME);
        twins.expect(HOME, vec![HOME, KP7], 500);
        let events = [(KP7, true, 150), (KP7, false, 170), (HOME, false, 520)];
        assert_eq!(heard(&mut twins, &events), [HOME, HOME, HOME]);
        assert_eq!(twins, Twins::default());
        // Two hotkeys bound to Enter: the second, from Enter, while keypad
        // Enter, known for the first, is held.
        twins.expect(ENTER, vec![ENTER, KP_ENTER], 600);
        assert_eq!(twins.hear(KP_ENTER, true, 630), ENTER);
        twins.expect(ENTER, vec![ENTER, KP_ENTER], 700);
        let events = [
            (ENTER, false, 730),
            (KP_ENTER, true, 760),
            (KP_ENTER, false, 790),
        ];
        assert_eq!(heard(&mut twins, &events), [ENTER, ENTER, ENTER]);
        assert_eq!(twins, Twins::default());
    }
}
