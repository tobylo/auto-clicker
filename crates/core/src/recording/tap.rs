//! How the controller and the input reader share a recording in progress.
//!
//! The controller alone starts and stops recordings: it puts a [`Recorder`]
//! in the [`RecordingSlot`] and takes it out again. The input reader holds a
//! [`RecordingFeed`] and only hands what it reads to the recorder that is
//! there, if any; it never starts or ends one. Both run on the daemon's one
//! thread, so the slot is a plain shared cell, and a stop takes the recorder
//! out at once, with no message to wait for.
//!
//! Each start and stop also bumps a counter the reader watches, so it opens
//! the devices a recording reads (mice) only while one runs, and reads what
//! every device holds when one starts.
//!
//! The reader also rings a motion notice after each move it feeds a running
//! recording ([`RecordingFeed::motion_read`]), which a position source that must
//! ask for the pointer waits on ([`RecordingFeed::motion`]): it asks on
//! motion, with no timer (W01 brief, W7). Moves between two waits count as
//! one.
//!
//! A recorder that fills up ([`Recorder::is_full`]) takes nothing more; the
//! feed that filled it wakes the controller ([`RecordingSlot::filled`]),
//! which stops and saves the recording, as at its time limit.
//!
//! A reader that hears the input on another thread (Windows' message
//! thread) tags what it heard with the recording it was heard for, the
//! count of starts and stops when that recording started
//! ([`RecordingFeed::generation`]), and hands it over as [`Heard`]
//! ([`RecordingFeed::heard`]): what was heard for a recording that has
//! ended never reaches the next.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, watch};

use super::{KeyInput, Layout, Point, PointerSource, Recorder, Taken};
use crate::hotkeys::DeviceId;

type Shared = Rc<RefCell<Option<Recorder>>>;

/// The controller's side: where recordings start and stop.
pub struct RecordingSlot {
    recorder: Shared,
    changes: watch::Sender<u64>,
    full: Rc<Notify>,
    moved: Rc<Notify>,
}

/// The input reader's side: what it feeds while a recording runs.
#[derive(Clone)]
pub struct RecordingFeed {
    recorder: Shared,
    changes: watch::Receiver<u64>,
    full: Rc<Notify>,
    moved: Rc<Notify>,
}

impl Default for RecordingSlot {
    fn default() -> Self {
        RecordingSlot::new()
    }
}

impl RecordingSlot {
    /// An empty slot.
    pub fn new() -> RecordingSlot {
        RecordingSlot {
            recorder: Rc::default(),
            changes: watch::Sender::new(0),
            full: Rc::default(),
            moved: Rc::default(),
        }
    }

    /// A feed for an input reader.
    pub fn feed(&self) -> RecordingFeed {
        RecordingFeed {
            recorder: Rc::clone(&self.recorder),
            changes: self.changes.subscribe(),
            full: Rc::clone(&self.full),
            moved: Rc::clone(&self.moved),
        }
    }

    /// Starts recording into `recorder`.
    pub fn start(&self, recorder: Recorder) {
        self.recorder.replace(Some(recorder));
        self.changed();
    }

    /// Stops recording; the recorder, if one ran.
    pub fn take(&self) -> Option<Recorder> {
        let taken = self.recorder.take();
        if taken.is_some() {
            self.changed();
        }
        taken
    }

    /// The count of starts and stops so far, as the feeds see it
    /// ([`RecordingFeed::generation`]).
    pub fn generation(&self) -> u64 {
        *self.changes.borrow()
    }

    /// Whether the recording that runs is full.
    pub fn is_full(&self) -> bool {
        self.recorder
            .borrow()
            .as_ref()
            .is_some_and(Recorder::is_full)
    }

    /// Waits until a feed may have filled the recorder; check
    /// [`RecordingSlot::is_full`], since a wake can be left over from a
    /// recording that has ended.
    pub async fn filled(&self) {
        self.full.notified().await;
    }

    fn changed(&self) {
        self.changes
            .send_modify(|count| *count = count.wrapping_add(1));
    }
}

impl RecordingFeed {
    /// Whether a recording runs.
    pub fn recording(&self) -> bool {
        self.recorder.borrow().is_some()
    }

    /// Hands something to the recorder, if a recording runs.
    pub fn with(&self, feed: impl FnOnce(&mut Recorder)) {
        if let Some(recorder) = self.recorder.borrow_mut().as_mut() {
            feed(recorder);
            if recorder.is_full() {
                self.full.notify_one();
            }
        }
    }

    /// Hands relative motion at `time` to the recorder, if a recording
    /// runs, and rings the motion notice when it moved the pointer.
    pub fn motion_read(&self, time: Duration, dx: i32, dy: i32) {
        let mut fed = false;
        self.with(|recorder| {
            recorder.motion(time, dx, dy);
            fed = true;
        });
        let moved = dx != 0 || dy != 0;
        if fed && moved {
            self.moved.notify_one();
        }
    }

    /// Waits until the pointer moved while a recording ran, since this was
    /// last called. A move rung before a recording stopped can still wake
    /// it once after: check [`RecordingFeed::recording`].
    pub async fn motion(&self) {
        self.moved.notified().await;
    }

    /// The count of starts and stops so far: while a recording runs, the
    /// one that identifies it.
    pub fn generation(&self) -> u64 {
        *self.changes.borrow()
    }

    /// Hands what was heard when and for the recording `stamp` says to the
    /// recorder, if that recording still runs. Every key `device` holds is
    /// one device's: on Windows, the system's.
    pub fn heard(&self, device: DeviceId, stamp: Stamp, heard: Heard) {
        let Stamp { recording, time } = stamp;
        if !self.recording() || self.generation() != recording {
            return;
        }
        match heard {
            Heard::Key(input) => self.with(|recorder| recorder.key(device, input, time)),
            Heard::Motion { dx, dy } => self.motion_read(time, dx, dy),
            Heard::Wheel(notches) => self.with(|recorder| recorder.wheel(time, notches)),
            Heard::Position { point, by, on } => self.with(|recorder| {
                let taken = Taken { by, on: Some(&on) };
                recorder.position(time, point, taken);
            }),
            Heard::Held(held) => self.with(|recorder| {
                // What the state cannot tell keeps what was heard of it,
                // and the start hotkey's key stays left out.
                let kept: Vec<u16> = (held.unsure.iter().copied())
                    .filter(|&code| recorder.knows_held(device, code))
                    .collect();
                let holds = |code| held.down.contains(&code) || kept.contains(&code);
                recorder.resync(device, holds, time);
                // Read once at the start, and again after a reset: either
                // way every device has been read.
                recorder.start_read();
            }),
        }
    }

    /// Waits until a recording started or stopped since this was last
    /// called (or since the feed was made). Never resolves once the slot is
    /// gone.
    pub async fn changed(&mut self) {
        if self.changes.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// When something was heard, and for which recording: the
/// [`RecordingFeed::generation`] that named it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub recording: u64,
    pub time: Duration,
}

/// What a reader heard for a recording, without its time.
///
/// Deliberately without `Debug`: a key heard can never be printed.
#[derive(Clone, PartialEq, Eq)]
pub enum Heard {
    /// A key or button went down or came up, or a press fired a hotkey.
    Key(KeyInput),
    /// Relative pointer motion.
    Motion { dx: i32, dy: i32 },
    /// Whole wheel notches; positive scrolls up.
    Wheel(i32),
    /// Where the pointer was, as `by` reported it on the screens `on`:
    /// counted from their top-left corner, as the layout is.
    Position {
        point: Point,
        by: PointerSource,
        on: Arc<Layout>,
    },
    /// What is held now, as the system's key state says: at the start,
    /// and again whenever what was heard may have missed a change.
    Held(HeldNow),
}

/// The keys and buttons held now, by their codes.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HeldNow {
    /// Held.
    pub down: Vec<u16>,
    /// Held or not: the state says only that one of the keys that share
    /// a virtual key is down (Home or keypad 7). Each stays as it was
    /// heard, so a reset neither presses nor releases it.
    pub unsure: Vec<u16>,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;
    use crate::hotkeys::Bindings;
    use crate::recording::Ending;
    use crate::recording::tests::created;

    fn recorder() -> Recorder {
        Recorder::new(Bindings::default(), Duration::ZERO, created(), None)
    }

    #[tokio::test]
    async fn the_feed_reaches_only_a_running_recorder_and_sees_each_change() {
        let slot = RecordingSlot::new();
        let mut feed = slot.feed();
        let mut fed = 0;
        feed.with(|_| fed += 1);
        assert!(!feed.recording());

        slot.start(recorder());
        timeout(Duration::from_secs(5), feed.changed())
            .await
            .unwrap();
        feed.with(|_| fed += 1);
        assert!(feed.recording());

        assert!(slot.take().is_some());
        assert!(slot.take().is_none());
        assert!(!feed.recording());
        timeout(Duration::from_secs(5), feed.changed())
            .await
            .unwrap();
        feed.with(|_| fed += 1);
        assert_eq!((fed, feed.recording()), (1, false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_feed_that_fills_the_recorder_wakes_the_slot() {
        let slot = RecordingSlot::new();
        let feed = slot.feed();
        slot.start(recorder().with_budget(0));
        assert!(!slot.is_full());
        let quiet = timeout(Duration::from_secs(1), slot.filled()).await;
        assert!(quiet.is_err(), "woke before anything filled it");
        feed.with(|recorder| recorder.wheel(Duration::from_millis(1), 1));
        feed.with(|recorder| recorder.wheel(Duration::from_millis(5), 1));
        timeout(Duration::from_secs(1), slot.filled())
            .await
            .unwrap();
        assert!(slot.is_full());
        drop(slot.take());
        assert!(!slot.is_full());
    }

    #[tokio::test(start_paused = true)]
    async fn motion_rings_only_while_recording_and_moves_count_as_one() {
        let slot = RecordingSlot::new();
        let feed = slot.feed();
        let source = slot.feed();
        let at = Duration::from_millis(1);
        feed.motion_read(at, 1, 0);
        let idle = timeout(Duration::from_secs(1), source.motion()).await;
        assert!(idle.is_err(), "rang while idle");
        slot.start(recorder());
        feed.motion_read(at, 0, 0);
        let still = timeout(Duration::from_secs(1), source.motion()).await;
        assert!(still.is_err(), "rang for a move by nothing");
        feed.motion_read(at, 1, 0);
        feed.motion_read(at, 0, -1);
        timeout(Duration::from_secs(1), source.motion())
            .await
            .unwrap();
        let again = timeout(Duration::from_secs(1), source.motion()).await;
        assert!(again.is_err(), "two moves woke it twice");
        let recording = slot.take().unwrap();
        assert!(
            recording
                .finish(Ending::At(Duration::from_millis(5)))
                .unwrap()
                .is_some()
        );
    }

    fn held_now(down: Vec<u16>, unsure: Vec<u16>) -> HeldNow {
        HeldNow { down, unsure }
    }

    /// Heard `millis` ms in, for the recording `recording` names.
    fn at(recording: u64, millis: u64) -> Stamp {
        Stamp {
            recording,
            time: Duration::from_millis(millis),
        }
    }

    #[test]
    fn what_was_heard_reaches_only_the_recording_it_was_heard_for() {
        use crate::input::{Button, Held, Key};
        use crate::recording::Change;
        let ms = Duration::from_millis;
        let device = DeviceId(0);
        let slot = RecordingSlot::new();
        let feed = slot.feed();
        let w = Key::from_name("w").unwrap().code();
        let left = Button::Left.code();
        // Nothing runs: nothing is fed, whatever it names.
        feed.heard(device, at(feed.generation(), 1), Heard::Wheel(1));
        slot.start(recorder());
        let first = feed.generation();
        drop(slot.take());
        slot.start(recorder());
        let second = feed.generation();
        assert_ne!(first, second);
        // Heard for the recording that ended: dropped.
        feed.heard(device, at(first, 2), Heard::Wheel(5));
        // What is held at the start is pressed then, and the reader has
        // read every device.
        feed.heard(
            device,
            at(second, 3),
            Heard::Held(held_now(vec![w], Vec::new())),
        );
        feed.heard(device, at(second, 4), Heard::Motion { dx: 2, dy: -1 });
        feed.heard(device, at(second, 5), Heard::Key(KeyInput::press(left)));
        feed.heard(device, at(second, 6), Heard::Key(KeyInput::release(left)));
        feed.heard(device, at(second, 7), Heard::Wheel(-2));
        // A reset that finds W up releases it.
        feed.heard(device, at(second, 8), Heard::Held(HeldNow::default()));
        let recording = slot
            .take()
            .unwrap()
            .finish(Ending::At(ms(9)))
            .unwrap()
            .unwrap();
        let changes: Vec<(u64, Change)> = recording
            .events()
            .iter()
            .map(|event| (event.at / 1000, event.change))
            .collect();
        let key = Held::Key(Key::new(w).unwrap());
        assert_eq!(
            changes,
            [
                (3, Change::Press(key)),
                (4, Change::Move { dx: 2, dy: -1 }),
                (5, Change::Press(Held::Button(Button::Left))),
                (6, Change::Release(Held::Button(Button::Left))),
                (7, Change::Wheel(-2)),
                (8, Change::Release(key)),
            ]
        );
    }

    #[test]
    fn a_held_read_at_the_start_leaves_the_start_hotkeys_keys_out() {
        let ms = Duration::from_millis;
        let device = DeviceId(0);
        let bindings = Bindings::default();
        let chord = bindings.toggle_recording;
        let slot = RecordingSlot::new();
        let feed = slot.feed();
        slot.start(Recorder::new(
            bindings,
            Duration::ZERO,
            created(),
            Some(chord),
        ));
        let mut held: Vec<u16> = chord.modifiers().iter().flat_map(|m| m.codes()).collect();
        held.push(chord.key().code());
        feed.heard(
            device,
            at(feed.generation(), 1),
            Heard::Held(held_now(held.clone(), Vec::new())),
        );
        // Their releases are dropped with them.
        for &code in &held {
            let stamp = at(feed.generation(), 2);
            feed.heard(device, stamp, Heard::Key(KeyInput::release(code)));
        }
        let recording = slot.take().unwrap().finish(Ending::At(ms(3))).unwrap();
        assert!(recording.is_none(), "kept some of the start hotkey");
    }

    #[test]
    fn a_start_hotkey_key_the_state_cannot_tell_apart_stays_left_out() {
        let ms = Duration::from_millis;
        let device = DeviceId(0);
        let bindings = Bindings::default();
        let chord = bindings.toggle_recording;
        let slot = RecordingSlot::new();
        let feed = slot.feed();
        slot.start(Recorder::new(
            bindings,
            Duration::ZERO,
            created(),
            Some(chord),
        ));
        let now = feed.generation();
        let modifiers: Vec<u16> = chord.modifiers().iter().flat_map(|m| m.codes()).collect();
        let key = chord.key().code();
        // Its key shares a virtual key with another (as Enter does).
        let unsure = || held_now(modifiers.clone(), vec![key]);
        feed.heard(device, at(now, 1), Heard::Held(unsure()));
        // A reset while it is still down keeps it out, and so does its
        // repeat and release.
        feed.heard(device, at(now, 2), Heard::Held(unsure()));
        feed.heard(device, at(now, 3), Heard::Key(KeyInput::press(key)));
        feed.heard(device, at(now, 4), Heard::Key(KeyInput::release(key)));
        for &code in &modifiers {
            feed.heard(device, at(now, 5), Heard::Key(KeyInput::release(code)));
        }
        let recording = slot.take().unwrap().finish(Ending::At(ms(6))).unwrap();
        assert!(recording.is_none(), "kept some of the start hotkey");
    }

    #[test]
    fn a_key_the_state_cannot_tell_apart_stays_as_it_was_heard() {
        use crate::input::{Held, Key};
        use crate::recording::Change;
        let device = DeviceId(0);
        let code = |name| Key::from_name(name).unwrap().code();
        let (home, kp7) = (code("home"), code("kp7"));
        let slot = RecordingSlot::new();
        let feed = slot.feed();
        slot.start(recorder());
        let now = feed.generation();
        // Unsure at the start: neither is pressed.
        feed.heard(
            device,
            at(now, 1),
            Heard::Held(held_now(Vec::new(), vec![home, kp7])),
        );
        feed.heard(device, at(now, 2), Heard::Key(KeyInput::press(home)));
        // A reset that cannot tell them apart keeps Home down, and KP7 up.
        feed.heard(
            device,
            at(now, 3),
            Heard::Held(held_now(Vec::new(), vec![home, kp7])),
        );
        // Their key up: both are up.
        feed.heard(device, at(now, 4), Heard::Held(HeldNow::default()));
        let recording = slot
            .take()
            .unwrap()
            .finish(Ending::At(Duration::from_millis(5)));
        let changes: Vec<(u64, Change)> = recording
            .unwrap()
            .unwrap()
            .events()
            .iter()
            .map(|event| (event.at / 1000, event.change))
            .collect();
        let home = Held::Key(Key::new(home).unwrap());
        assert_eq!(
            changes,
            [(2, Change::Press(home)), (4, Change::Release(home))]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_feed_without_its_slot_waits_forever() {
        let mut feed = RecordingSlot::new().feed();
        let waited = timeout(Duration::from_secs(3600), feed.changed()).await;
        assert!(waited.is_err());
    }
}
