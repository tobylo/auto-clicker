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
//! One case reads wrong: one of the other keys pressed afresh while the
//! hotkey's own key is still held, before that key repeats, is taken for
//! it.

/// What is known of the key that set off the last hotkey delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Twin {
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
    /// What to wait for after a hotkey on `bound`, which the keys
    /// `set_off_by` set off, was delivered at tick count `since`; `None`
    /// when only `bound` sets it off.
    pub(super) fn after(bound: u16, set_off_by: Vec<u16>, since: u32) -> Option<Twin> {
        (set_off_by.iter().any(|&code| code != bound)).then_some(Twin::Unseen {
            bound,
            set_off_by,
            since,
        })
    }
}

/// What a key event of `code`, down or up, at tick count `tick`, is heard
/// as by the recording, and what is known after it.
pub(super) fn hear(twin: Option<Twin>, code: u16, down: bool, tick: u32) -> (u16, Option<Twin>) {
    match twin {
        Some(Twin::Unseen {
            bound,
            set_off_by,
            since,
        }) if set_off_by.contains(&code) && !before(tick, since) => match code == bound {
            true => (code, None),
            false => (bound, down.then_some(Twin::Down { key: code, bound })),
        },
        Some(Twin::Down { key, bound }) if key == code => {
            (bound, down.then_some(Twin::Down { key, bound }))
        }
        other => (code, other),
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
    const A: u16 = 30;

    fn unseen(since: u32) -> Option<Twin> {
        Twin::after(ENTER, vec![ENTER, KP_ENTER], since)
    }

    /// Each event's code as heard, through the state from `start`.
    fn heard(start: Option<Twin>, events: &[(u16, bool, u32)]) -> (Vec<u16>, Option<Twin>) {
        let mut twin = start;
        let mut codes = Vec::new();
        for &(code, down, tick) in events {
            let (as_, next) = hear(twin, code, down, tick);
            codes.push(as_);
            twin = next;
        }
        (codes, twin)
    }

    #[test]
    fn a_hotkey_only_its_own_key_sets_off_waits_for_nothing() {
        assert_eq!(Twin::after(A, vec![A], 5), None);
    }

    #[test]
    fn the_other_key_is_heard_as_the_bound_one_until_it_comes_up() {
        let events = [
            (A, true, 100),
            (KP_ENTER, true, 130),
            (KP_ENTER, false, 150),
            (KP_ENTER, true, 400),
        ];
        let (codes, left) = heard(unseen(100), &events);
        // Its repeat and release as Enter's; once up, keypad Enter is itself.
        assert_eq!(codes, [A, ENTER, ENTER, KP_ENTER]);
        assert_eq!(left, None);
    }

    #[test]
    fn the_bound_key_itself_settles_it_at_once() {
        let events = [(ENTER, false, 120), (KP_ENTER, true, 130)];
        let (codes, left) = heard(unseen(100), &events);
        assert_eq!(codes, [ENTER, KP_ENTER]);
        assert_eq!(left, None);
    }

    #[test]
    fn what_came_before_the_hotkey_is_itself() {
        // An earlier tap of keypad Enter, drained with the hotkey.
        let events = [(KP_ENTER, true, 90), (KP_ENTER, false, 95)];
        let (codes, left) = heard(unseen(100), &events);
        assert_eq!(codes, [KP_ENTER, KP_ENTER]);
        assert_eq!(left, unseen(100));
        // Across the tick count's wrap.
        assert!(before(u32::MAX - 5, 3));
        assert!(!before(3, u32::MAX - 5));
    }
}
