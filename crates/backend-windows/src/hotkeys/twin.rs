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

/// A key event as raw input gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct KeyEvent {
    pub(super) code: u16,
    pub(super) down: bool,
    /// Its message's tick count.
    pub(super) tick: u32,
}

/// A hotkey delivered: the key it is bound to, the keys that set it off,
/// and its message's tick count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Delivered {
    pub(super) bound: u16,
    pub(super) set_off_by: Vec<u16>,
    pub(super) since: u32,
}

impl Delivered {
    /// Whether `event` may be of the key that set it off: one of those
    /// keys, at its tick count or after, across the count's wrap.
    fn may_be(&self, event: KeyEvent) -> bool {
        let before = event.tick.wrapping_sub(self.since).cast_signed() < 0;
        self.set_off_by.contains(&event.code) && !before
    }
}

/// What is known of the key that set off one hotkey delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Twin {
    /// One of its keys went down at its tick count or after, heard as its
    /// bound key; which one, its first event will say.
    Unseen(Delivered),
    /// `key` went down for it, heard as `bound` until it comes up.
    Down { key: u16, bound: u16 },
}

impl Twin {
    fn bound(&self) -> u16 {
        match self {
            Twin::Unseen(delivered) => delivered.bound,
            Twin::Down { bound, .. } => *bound,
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
    /// A hotkey was delivered: nothing is kept when only its bound key
    /// sets it off. What is known of earlier ones stays, on the same key
    /// too: each is settled by its own key's next event, and its events
    /// still queued from before this one are its own.
    pub(super) fn expect(&mut self, delivered: Delivered) {
        let bound = delivered.bound;
        if delivered.set_off_by.iter().any(|&code| code != bound) {
            self.open.push(Twin::Unseen(delivered));
        }
    }

    /// Forgets the hotkeys whose key is not known yet on keys `held` says
    /// are up, when `quiet` says, asked after the keys, that no input is
    /// queued: with all input heard, no event of their press can still
    /// come, so an entry its events went by unseen cannot take a later
    /// press. A release queued before the keys were read keeps them. A key
    /// known down stays its hotkey's until its own release: another key
    /// of its virtual key coming up reads that virtual key up.
    pub(super) fn settle(&mut self, held: impl Fn(u16) -> bool, quiet: impl FnOnce() -> bool) {
        let keep: Vec<bool> = self
            .open
            .iter()
            .map(|twin| matches!(twin, Twin::Down { .. }) || held(twin.bound()))
            .collect();
        if keep.iter().all(|&held| held) || !quiet() {
            return;
        }
        let mut keep = keep.into_iter();
        self.open.retain(|_| keep.next().unwrap_or(true));
    }

    /// What `event` is heard as: a key known to be down for one hotkey is
    /// that one's until it is up; otherwise the first hotkey whose key it
    /// may be takes it, unless the recording heard it go down itself.
    pub(super) fn hear(&mut self, event: KeyEvent) -> u16 {
        let KeyEvent { code, down, .. } = event;
        let known = |twin: &Twin| matches!(twin, Twin::Down { key, .. } if *key == code);
        let unseen =
            |twin: &Twin| matches!(twin, Twin::Unseen(delivered) if delivered.may_be(event));
        let own = self.down.contains(&code);
        let claimed = self
            .open
            .iter()
            .position(known)
            .or_else(|| self.open.iter().position(unseen).filter(|_| !own));
        let Some(at) = claimed else {
            self.own(event);
            return code;
        };
        let bound = self.open.remove(at).bound();
        if code == bound {
            self.own(event);
        } else if down {
            self.open.push(Twin::Down { key: code, bound });
        }
        bound
    }

    /// `event`'s key went down or up as itself.
    fn own(&mut self, event: KeyEvent) {
        self.down.retain(|&held| held != event.code);
        if event.down {
            self.down.push(event.code);
        }
    }
}

#[cfg(test)]
mod tests;
