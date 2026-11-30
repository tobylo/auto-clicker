//! The hotkeys' registration on a real message thread. Raw input is
//! registered per process and hotkeys for the whole session, so the tests
//! take turns, and use combinations no one else does. `RegisterHotKey`
//! needs a desktop (over SSH it fails with error 1459), so they run in the
//! WN01 VM's desktop, from the dev box:
//!
//! ```text
//! scripts/windows-vm/vm run --timeout 900 --workdir 'C:\work\<dir>' -- cargo test --locked -p auto-clicker-backend-windows hotkeys:: -- --ignored
//! ```

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::{GetRegisteredRawInputDevices, RAWINPUTDEVICE};

use super::*;
use crate::message_thread::tests::{ARRIVAL, JOIN, started};

/// One test at a time: what they register is shared.
pub(super) static TURN: Mutex<()> = Mutex::new(());

fn binding(text: &str) -> Binding {
    Binding::parse(text).unwrap()
}

/// Bindings nothing else on a test machine holds.
pub(super) fn rare() -> Bindings {
    Bindings {
        toggle_clicking: binding("Ctrl+Alt+Shift+F21"),
        toggle_recording: binding("Ctrl+Alt+Shift+F22"),
        toggle_playback: binding("Ctrl+Alt+Shift+F23"),
    }
}

/// A table of this process alone: the program holds nothing.
pub(super) fn own() -> Arc<Table> {
    Arc::new(Table::private())
}

/// A sink whose events arrive on a channel.
pub(super) fn sink() -> (Sink, mpsc::Receiver<HotkeyEvent>) {
    let (events, received) = mpsc::channel();
    let events = Mutex::new(events);
    let sink: Sink = Arc::new(move |event| {
        let _ = events.lock().unwrap().send(event);
    });
    (sink, received)
}

fn next(received: &mpsc::Receiver<HotkeyEvent>) -> HotkeyEvent {
    received.recv_timeout(ARRIVAL).unwrap()
}

/// How many kinds of raw input this process reads.
#[allow(unsafe_code)]
pub(super) fn raw_registrations() -> u32 {
    let mut count = 0u32;
    let size = u32::try_from(size_of::<RAWINPUTDEVICE>()).unwrap();
    // SAFETY: a null buffer asks for the count alone.
    unsafe { GetRegisteredRawInputDevices(null_mut(), &mut count, size) };
    count
}

/// Waits until this process reads `count` kinds of raw input.
pub(super) fn reads(count: u32) {
    let deadline = Instant::now() + ARRIVAL;
    while raw_registrations() != count {
        assert!(Instant::now() < deadline, "still {}", raw_registrations());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether `binding` is free: this thread can register it, and does not
/// keep it.
#[allow(unsafe_code)]
fn free(binding: Binding) -> bool {
    let vk = virtual_key(binding.key()).unwrap();
    let modifiers = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
    // SAFETY: a thread hotkey (no window), removed again at once.
    unsafe {
        let took = RegisterHotKey(null_mut(), 0xB00, modifiers, u32::from(vk)) != 0;
        if took {
            UnregisterHotKey(null_mut(), 0xB00);
        }
        took
    }
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn the_keyboard_is_read_only_while_asked_and_the_hotkeys_go_with_their_reader() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (sink, received) = sink();
    let reading = thread.remote().read_hotkeys(rare(), own(), sink).unwrap();
    assert_eq!(
        next(&received),
        HotkeyEvent::Triggers(Triggers::bound(&rare(), |b| setting_off(b.key())))
    );
    assert_eq!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Available)
    );
    assert!(!free(rare().toggle_clicking), "registered");
    // Idle: no raw input.
    assert_eq!(raw_registrations(), 0);
    let stops = Watching {
        release: false,
        stops: vec![Action::ToggleClicking],
    };
    reading.watch(stops).unwrap();
    reads(1);
    reading.watch(Watching::default()).unwrap();
    reads(0);
    drop(reading);
    let deadline = Instant::now() + ARRIVAL;
    while !free(rare().toggle_clicking) {
        assert!(Instant::now() < deadline, "the hotkey stayed registered");
        std::thread::sleep(Duration::from_millis(5));
    }
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn a_replaced_readers_end_leaves_its_replacements_hotkeys() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (first_sink, _first) = sink();
    let first = thread
        .remote()
        .read_hotkeys(rare(), own(), first_sink)
        .unwrap();
    let (second_sink, second) = sink();
    let replacement = thread
        .remote()
        .read_hotkeys(rare(), own(), second_sink)
        .unwrap();
    drop(first);
    assert_eq!(
        next(&second),
        HotkeyEvent::Triggers(Triggers::bound(&rare(), |b| setting_off(b.key())))
    );
    assert_eq!(next(&second), HotkeyEvent::Status(HotkeyStatus::Available));
    // Raw input read for the replacement shows the thread got past the
    // first reader's end: its hotkeys stayed.
    let stops = Watching {
        release: false,
        stops: vec![Action::ToggleClicking],
    };
    replacement.watch(stops).unwrap();
    reads(1);
    assert!(!free(rare().toggle_clicking));
    replacement.watch(Watching::default()).unwrap();
    reads(0);
    drop(replacement);
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
#[allow(unsafe_code)]
fn a_combination_another_program_holds_is_refused_by_name_and_the_rest_work() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let held = rare().toggle_recording;
    let vk = virtual_key(held.key()).unwrap();
    let modifiers = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
    // SAFETY: a hotkey of this test's thread, removed below.
    assert_ne!(
        unsafe { RegisterHotKey(null_mut(), 0xB01, modifiers, u32::from(vk)) },
        0
    );
    let (thread, _) = started();
    let (sink, received) = sink();
    let reading = thread.remote().read_hotkeys(rare(), own(), sink).unwrap();
    next(&received);
    let refused = vec![Unregistered {
        hotkey: held,
        why: NotRegistered::Taken,
    }];
    assert_eq!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Refused(refused))
    );
    assert!(!free(rare().toggle_clicking), "the others are registered");
    drop(reading);
    thread.quit_and_join(JOIN).unwrap();
    // SAFETY: registered above by this thread.
    unsafe { UnregisterHotKey(null_mut(), 0xB01) };
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn the_windows_end_stops_the_reading_and_frees_the_hotkeys() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (sink, received) = sink();
    let reading = thread.remote().read_hotkeys(rare(), own(), sink).unwrap();
    next(&received);
    let stops = Watching {
        release: false,
        stops: vec![Action::ToggleClicking],
    };
    reading.watch(stops).unwrap();
    reads(1);
    thread.quit_and_join(JOIN).unwrap();
    assert_eq!(raw_registrations(), 0);
    assert!(free(rare().toggle_clicking));
    drop(reading);
}

#[test]
fn a_hotkey_is_set_off_by_every_key_windows_gives_its_virtual_key() {
    let key = |name| Key::from_name(name).unwrap();
    let enter = setting_off(key("enter"));
    assert!(
        enter.contains(&key("enter")) && enter.contains(&key("kpenter")),
        "{enter:?}"
    );
    assert_eq!(setting_off(key("f6")), [key("f6")]);
}

/// Lets go of these keys (by scan code) when dropped, so a test that fails
/// leaves nothing down.
struct LetGo<'a>(&'a [u16]);

impl Drop for LetGo<'_> {
    fn drop(&mut self) {
        let up: Vec<(u16, bool)> = self.0.iter().map(|&scan| (scan, false)).collect();
        let _ = crate::desktop::keys(&up);
    }
}

/// The events that arrive within `within`.
fn arrived(received: &mpsc::Receiver<HotkeyEvent>, within: Duration) -> Vec<HotkeyEvent> {
    let deadline = Instant::now() + within;
    let mut events = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match received.recv_timeout(left) {
            Ok(event) => events.push(event),
            Err(_) => break,
        }
    }
    events
}

#[test]
#[ignore = "registers hotkeys and presses keys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn a_tap_seen_both_ways_while_stops_are_read_fires_once() {
    use crate::desktop::keys;
    // Ctrl, Alt, Shift and F21 (`rare`'s clicking hotkey) by scan code.
    const TAP: [(u16, bool); 8] = [
        (0x1d, true),
        (0x38, true),
        (0x2a, true),
        (0x6c, true),
        (0x6c, false),
        (0x2a, false),
        (0x38, false),
        (0x1d, false),
    ];
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (sink, received) = sink();
    let reading = thread.remote().read_hotkeys(rare(), own(), sink).unwrap();
    next(&received);
    next(&received);
    let stops = Watching {
        release: false,
        stops: vec![Action::ToggleClicking],
    };
    reading.watch(stops).unwrap();
    reads(1);
    let _up = LetGo(&[0x1d, 0x38, 0x2a, 0x6c]);
    // Each tap's keys go in at once, as a macro pad sends them: its
    // release is queued with its press, behind its hotkey.
    for round in 0..20 {
        keys(&TAP).unwrap();
        let fired: Vec<_> = arrived(&received, Duration::from_millis(200))
            .into_iter()
            .filter(|event| matches!(event, HotkeyEvent::Fired(_)))
            .collect();
        assert_eq!(
            fired,
            [HotkeyEvent::Fired(Action::ToggleClicking)],
            "round {round}"
        );
    }
    drop(reading);
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "registers hotkeys and presses keys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn releases_queued_before_a_hotkey_go_first_however_many() {
    use crate::desktop::keys;
    const MODIFIERS: [u16; 3] = [0x1d, 0x38, 0x2a];
    // F24, which no hotkey uses, and F22, `rare`'s recording hotkey.
    const FILLER: u16 = 0x76;
    const F22: u16 = 0x6d;
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (sink, received) = sink();
    let reading = thread.remote().read_hotkeys(rare(), own(), sink).unwrap();
    next(&received);
    next(&received);
    let stops = Watching {
        release: false,
        stops: vec![Action::ToggleClicking],
    };
    reading.watch(stops).unwrap();
    reads(1);
    // In one go: the modifiers down, a burst of other input, the modifiers
    // up, then down again with F22, and kept down.
    let _up = LetGo(&[MODIFIERS[0], MODIFIERS[1], MODIFIERS[2], FILLER, F22]);
    let mut tap: Vec<(u16, bool)> = MODIFIERS.iter().map(|&scan| (scan, true)).collect();
    for _ in 0..300 {
        tap.extend([(FILLER, true), (FILLER, false)]);
    }
    tap.extend(MODIFIERS.iter().map(|&scan| (scan, false)));
    tap.extend(MODIFIERS.iter().map(|&scan| (scan, true)));
    tap.extend([(F22, true), (F22, false)]);
    keys(&tap).unwrap();
    // The older releases do not end the newer press's wait.
    assert_eq!(
        arrived(&received, Duration::from_millis(500)),
        [HotkeyEvent::Fired(Action::ToggleRecording)]
    );
    let up: Vec<(u16, bool)> = MODIFIERS.iter().map(|&scan| (scan, false)).collect();
    keys(&up).unwrap();
    assert_eq!(next(&received), HotkeyEvent::ModifiersReleased);
    drop(reading);
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
fn a_hotkey_on_a_key_raw_input_reports_otherwise_is_not_registered_yet() {
    for text in ["Ctrl+Alt+SysRq", "Ctrl+Shift+Pause"] {
        assert!(not_yet(binding(text)).is_some(), "{text}");
    }
    assert_eq!(not_yet(binding("Ctrl+Shift+F6")), None);
}

#[test]
fn a_replacement_reader_takes_hotkey_ids_of_its_own() {
    let first: Vec<i32> = (0..3).map(|index| hotkey_id(7, index)).collect();
    let next: Vec<i32> = (0..3).map(|index| hotkey_id(8, index)).collect();
    assert!(
        first.iter().all(|id| !next.contains(id)),
        "{first:?} {next:?}"
    );
    for reader in [0, 1, u64::MAX] {
        for index in 0..3 {
            let id = hotkey_id(reader, index);
            assert!((1..0xC000).contains(&id), "{reader} {index}: {id}");
        }
    }
}

#[test]
fn a_key_the_layouts_disagree_on_moves() {
    assert!(moves(&[Some(0x59), Some(0x5a)]));
    assert!(!moves(&[Some(0x75), Some(0x75), Some(0x75)]));
    assert!(!moves(&[Some(0x75)]));
    // The function keys are the same key on every layout.
    assert_eq!(not_yet(binding("Ctrl+Shift+F7")), None);
}

/// A key the recording heard, sent nowhere.
fn heard_key(code: u16, pressed: bool) -> Sent {
    let nowhere: RecordSink = Arc::new(|_, _| {});
    Sent::Heard(nowhere, 1, Heard::Key(KeyInput::new(code, pressed)))
}

fn down(codes: &[u16]) -> impl Iterator<Item = Sent> + '_ {
    codes.iter().map(|&code| heard_key(code, true))
}

fn up(codes: &[u16]) -> impl Iterator<Item = Sent> + '_ {
    codes.iter().map(|&code| heard_key(code, false))
}

fn key_code_of(name: &str) -> u16 {
    auto_clicker_core::input::Key::from_name(name)
        .unwrap()
        .code()
}

/// `sent` as `(code, pressed, fired)`.
fn keys_of(sent: &[Sent]) -> Vec<(u16, bool, bool)> {
    sent.iter()
        .map(|one| match one {
            Sent::Heard(_, _, Heard::Key(input)) => {
                (input.code, input.pressed, input.fired.is_some())
            }
            _ => panic!("not a key"),
        })
        .collect()
}

#[test]
fn a_fired_press_goes_where_it_went_down_among_what_was_drained() {
    const CTRL: u16 = 29;
    const ALT: u16 = 56;
    const SHIFT: u16 = 42;
    let binding = rare().toggle_recording;
    let f22 = binding.key().code();
    let firing = || {
        let nowhere: RecordSink = Arc::new(|_, _| {});
        let press = KeyInput::press(f22).firing(Action::ToggleRecording);
        Sent::Heard(nowhere, 1, Heard::Key(press))
    };
    let chord = [CTRL, ALT, SHIFT];
    // An earlier tap's releases, then this one's presses and releases.
    let mut sent: Vec<Sent> = down(&chord)
        .chain(up(&chord))
        .chain(down(&chord))
        .chain(up(&[f22, SHIFT, ALT, CTRL]))
        .collect();
    place(&mut sent, firing(), binding);
    let placed = keys_of(&sent);
    assert_eq!(placed[9], (f22, true, true), "{placed:?}");
    assert_eq!(placed[10], (f22, false, false), "{placed:?}");
    // Nothing came up yet: last.
    let mut sent: Vec<Sent> = down(&chord).collect();
    place(&mut sent, firing(), binding);
    assert_eq!(keys_of(&sent)[3], (f22, true, true));
    // Its key repeating while the thread was busy: the first repeat is it.
    let mut sent: Vec<Sent> = down(&chord).chain(down(&[f22, f22])).collect();
    place(&mut sent, firing(), binding);
    let placed = keys_of(&sent);
    assert_eq!(
        placed[3..],
        [(f22, true, true), (f22, true, false)],
        "{placed:?}"
    );
    // Nothing drained.
    let mut sent = Vec::new();
    place(&mut sent, firing(), binding);
    assert_eq!(keys_of(&sent), [(f22, true, true)]);
    // Its modifiers went down before the drain, and the user let go and
    // pressed Ctrl again after: still before its own key's release.
    let mut sent: Vec<Sent> = up(&[f22, SHIFT, ALT, CTRL]).chain(down(&[CTRL])).collect();
    place(&mut sent, firing(), binding);
    assert_eq!(keys_of(&sent)[0], (f22, true, true), "{:?}", keys_of(&sent));
    // A later chord typed after it, all in one drain: the first span.
    let mut sent: Vec<Sent> = down(&chord)
        .chain(up(&[f22, SHIFT, ALT, CTRL]))
        .chain(down(&chord))
        .chain(up(&[SHIFT, ALT, CTRL]))
        .collect();
    place(&mut sent, firing(), binding);
    let placed = keys_of(&sent);
    assert_eq!(placed[3], (f22, true, true), "{placed:?}");
    assert_eq!(placed.iter().filter(|key| key.2).count(), 1);
    // The right-hand Ctrl stands for Ctrl.
    const RIGHT_CTRL: u16 = 97;
    let mut sent: Vec<Sent> = down(&[RIGHT_CTRL, ALT, SHIFT])
        .chain(up(&[f22, RIGHT_CTRL]))
        .collect();
    place(&mut sent, firing(), binding);
    assert_eq!(keys_of(&sent)[3], (f22, true, true));
    // A modifier let go before its key: before that release, and the keys
    // typed after stay after.
    let x = key_code_of("x");
    let mut sent: Vec<Sent> = down(&chord)
        .chain(up(&[CTRL, f22, ALT, SHIFT]))
        .chain(down(&[x]))
        .collect();
    place(&mut sent, firing(), binding);
    assert_eq!(keys_of(&sent)[3], (f22, true, true), "{:?}", keys_of(&sent));
    // Its modifiers held since before the drain, which holds only its
    // key's release: first.
    let mut sent: Vec<Sent> = up(&[f22]).collect();
    place(&mut sent, firing(), binding);
    assert_eq!(keys_of(&sent)[0], (f22, true, true));
    // An earlier tap of its key alone is no repeat: it goes once the chord
    // is down.
    let mut sent: Vec<Sent> = down(&[f22]).chain(up(&[f22])).chain(down(&chord)).collect();
    place(&mut sent, firing(), binding);
    let placed = keys_of(&sent);
    assert_eq!(placed[0], (f22, true, false), "{placed:?}");
    assert_eq!(placed[5], (f22, true, true), "{placed:?}");
    // Its modifiers never all down together: last, as nothing tells.
    let mut sent: Vec<Sent> = down(&[CTRL])
        .chain(up(&[CTRL]))
        .chain(down(&[ALT, SHIFT]))
        .collect();
    place(&mut sent, firing(), binding);
    assert_eq!(keys_of(&sent)[4], (f22, true, true));
}
