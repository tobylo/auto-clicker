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

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{UnregisterHotKey, VK_PAUSE, VK_SNAPSHOT};
use windows_sys::Win32::UI::Input::{GetRegisteredRawInputDevices, RAWINPUTDEVICE};

use super::*;
use crate::message_thread::tests::{ARRIVAL, JOIN, started};

mod positions;
mod rebinding;

/// One test at a time: what they register is shared.
pub(super) static TURN: Mutex<()> = Mutex::new(());

pub(super) fn binding(text: &str) -> Binding {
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

pub(super) fn next(received: &mpsc::Receiver<HotkeyEvent>) -> HotkeyEvent {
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
pub(super) fn free(binding: Binding) -> bool {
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
        HotkeyEvent::Triggers(Triggers::bound(&rare(), setting_off))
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
        HotkeyEvent::Triggers(Triggers::bound(&rare(), setting_off))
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
    let enter = setting_off(binding("Ctrl+Shift+Enter"));
    assert!(
        enter.contains(&key("enter")) && enter.contains(&key("kpenter")),
        "{enter:?}"
    );
    assert_eq!(setting_off(binding("Ctrl+Shift+F6")), [key("f6")]);
    // Ctrl+Pause registers Break's virtual key, which no other key gives.
    assert_eq!(setting_off(binding("Ctrl+Shift+Pause")), [key("pause")]);
}

/// Lets go of these keys (by scan code) when dropped, so a test that fails
/// leaves nothing down.
pub(super) struct LetGo<'a>(pub(super) &'a [u16]);

impl Drop for LetGo<'_> {
    /// Sends the releases until Windows takes them, for up to ten seconds
    /// (a desktop switch refuses them meanwhile).
    fn drop(&mut self) {
        let up: Vec<(u16, bool)> = self.0.iter().map(|&scan| (scan, false)).collect();
        until_taken(|| crate::desktop::keys(&up));
    }
}

/// Tries `send` until it succeeds, for up to ten seconds.
fn until_taken(send: impl Fn() -> std::io::Result<()>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while send().is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Lets go of Break (`E0 46`) when dropped.
struct LetGoBreak;

impl Drop for LetGoBreak {
    fn drop(&mut self) {
        until_taken(|| crate::desktop::key(0x46, true, false));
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
fn hotkeys_on_alt_printscreen_and_ctrl_pause_fire_from_a_keyboards_codes() {
    use crate::desktop::keys;
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (sink, received) = sink();
    let bindings = Bindings {
        toggle_clicking: binding("Ctrl+Alt+Shift+Pause"),
        toggle_recording: binding("Alt+SysRq"),
        ..rare()
    };
    let reading = thread.remote().read_hotkeys(bindings, own(), sink).unwrap();
    next(&received);
    assert_eq!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Available)
    );
    // Every key the test presses, Break's E0 46 included, goes up should
    // the test fail before its own releases.
    let up = LetGo(&[0x1d, 0x38, 0x2a, 0x54]);
    let let_go_of_break = LetGoBreak;
    // Break (E0 46) under Ctrl, Alt and Shift, as a keyboard sends it.
    keys(&[(0x1d, true), (0x38, true), (0x2a, true)]).unwrap();
    crate::desktop::key(0x46, true, true).unwrap();
    crate::desktop::key(0x46, true, false).unwrap();
    keys(&[(0x2a, false), (0x38, false), (0x1d, false)]).unwrap();
    // PrintScreen as 0x54 under Alt.
    keys(&[(0x38, true), (0x54, true), (0x54, false), (0x38, false)]).unwrap();
    // Every release went: nothing more is sent at the end.
    std::mem::forget(up);
    std::mem::forget(let_go_of_break);
    let fired: Vec<_> = arrived(&received, Duration::from_millis(500))
        .into_iter()
        .filter(|event| matches!(event, HotkeyEvent::Fired(_)))
        .collect();
    assert_eq!(
        fired,
        [
            HotkeyEvent::Fired(Action::ToggleClicking),
            HotkeyEvent::Fired(Action::ToggleRecording)
        ]
    );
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
fn a_hotkey_is_registered_on_any_key_a_binding_names_and_none_names_hangeul_or_hanja() {
    for text in ["Ctrl+Alt+SysRq", "Ctrl+Shift+Pause", "Ctrl+Shift+F6"] {
        assert_eq!(not_yet(binding(text)), None, "{text}");
    }
    // Hangeul and Hanja, whose codes from a keyboard are not measured.
    for code in [122, 123] {
        let key = Key::new(code).unwrap();
        let ctrl = auto_clicker_core::hotkeys::Modifiers::default().with(Modifier::Ctrl);
        assert_eq!(Binding::new(ctrl, key), None);
    }
}

#[test]
fn only_pause_is_held_as_break() {
    let key = |name| Key::from_name(name).unwrap();
    assert!(as_break(key("pause"), || true));
    assert!(!as_break(key("pause"), || false));
    assert!(!as_break(key("scrolllock"), || true));
}

#[test]
fn ctrl_and_pause_is_registered_as_break() {
    let cases = [
        ("Ctrl+Pause", VK_CANCEL),
        ("Ctrl+Shift+Pause", VK_CANCEL),
        ("Shift+Pause", VK_PAUSE),
        ("Alt+SysRq", VK_SNAPSHOT),
    ];
    for (text, vk) in cases {
        let registered = combination(binding(text)).map(|(_, vk)| vk);
        assert_eq!(registered, Some(u32::from(vk)), "{text}");
    }
}

#[test]
fn each_registration_takes_an_id_of_its_own_and_never_a_live_one() {
    // Ids a replaced reader used are not given again soon, so a hotkey
    // still queued for it matches none of its replacement's.
    let first: Vec<i32> = (0..3).map(|_| rebind::next_id(&[])).collect();
    let next: Vec<i32> = (0..3).map(|_| rebind::next_id(&[])).collect();
    assert!(
        first.iter().all(|id| !next.contains(id)),
        "{first:?} {next:?}"
    );
    // One still registered is passed over.
    let after = next[2] + 1;
    assert_eq!(rebind::next_id(&[after]), after + 1);
    // They come round within what Windows allows a program, 1 to 0xBFFF.
    rebind::NEXT_ID.set(0xBFFF);
    assert_eq!(rebind::next_id(&[]), 0xBFFF);
    assert_eq!(rebind::next_id(&[]), 1);
    assert_eq!(rebind::next_id(&[2]), 3);
}

#[test]
fn a_hotkey_on_a_key_that_shares_its_virtual_key_is_not_registered() {
    let shared = Some(NotRegistered::SharesKey);
    for text in [
        "Ctrl+Shift+Enter",
        "Ctrl+Shift+KPEnter",
        "Ctrl+Shift+Home",
        "Ctrl+Shift+End",
        "Ctrl+Shift+Up",
        "Ctrl+Shift+Down",
        "Ctrl+Shift+Left",
        "Ctrl+Shift+Right",
        "Ctrl+Shift+PageUp",
        "Ctrl+Shift+PageDown",
        "Ctrl+Shift+Insert",
        "Ctrl+Shift+Delete",
        "Ctrl+Shift+KP0",
        "Ctrl+Shift+KP1",
        "Ctrl+Shift+KP2",
        "Ctrl+Shift+KP3",
        "Ctrl+Shift+KP4",
        "Ctrl+Shift+KP6",
        "Ctrl+Shift+KP7",
        "Ctrl+Shift+KP8",
        "Ctrl+Shift+KP9",
        "Ctrl+Shift+KPDot",
    ] {
        assert_eq!(not_yet(binding(text)), shared, "{text}");
    }
    assert_eq!(not_yet(binding("Ctrl+Shift+F7")), None);
    // Zenkaku/Hankaku goes as F24's own code: F24 is no shared key.
    assert_eq!(not_yet(binding("Ctrl+Alt+Shift+F24")), None);
}

#[test]
fn a_key_the_layouts_disagree_on_moves() {
    assert!(moves(&[Some(0x59), Some(0x5a)]));
    assert!(!moves(&[Some(0x75), Some(0x75), Some(0x75)]));
    assert!(!moves(&[Some(0x75)]));
    // The function keys are the same key on every layout.
    assert_eq!(not_yet(binding("Ctrl+Shift+F7")), None);
}

#[test]
fn heard_input_is_stamped_with_how_long_ago_it_happened() {
    assert_eq!(super::age(100, 90), Duration::from_millis(10));
    // The tick count wraps after 49.7 days.
    assert_eq!(super::age(5, u32::MAX - 4), Duration::from_millis(10));
    // A tick that reads as later is no time ago.
    assert_eq!(super::age(90, 100), Duration::ZERO);
}

/// A key the recording heard at `tick`, sent nowhere; firing `action` when
/// given.
pub(super) fn heard_key(code: u16, pressed: bool, fired: Option<Action>, tick: u32) -> Sent {
    let nowhere: RecordSink = Arc::new(|_, _| {});
    let input = KeyInput::new(code, pressed);
    let input = match fired {
        Some(action) => input.firing(action),
        None => input,
    };
    Sent::Heard(nowhere, 1, Heard::Key(input), At::Tick(tick))
}

pub(super) fn fired_event(action: Action) -> Sent {
    let nowhere: Sink = Arc::new(|_| {});
    Sent::Hotkey(nowhere, HotkeyEvent::Fired(action))
}

/// `sent` as what each is: a key `(code, pressed, fired)`, or the event.
fn shown_sent(sent: &[Sent]) -> Vec<String> {
    sent.iter()
        .map(|one| match one {
            Sent::Heard(_, _, Heard::Key(input), _) => {
                format!("{} {} {}", input.code, input.pressed, input.fired.is_some())
            }
            Sent::Hotkey(_, event) => format!("{event:?}"),
            Sent::Heard(..) => "other".to_owned(),
        })
        .collect()
}

#[test]
fn a_raw_firing_from_the_hotkeys_own_repeat_is_the_same_press_and_an_earlier_one_is_not() {
    let stop = Action::ToggleRecording;
    let f7 = 65;
    let x = 45;
    // The hotkey went down at 100; X at 200; its key repeated at 600 and
    // fired from raw input, then came up.
    let mut sent = vec![
        heard_key(x, true, None, 200),
        heard_key(f7, true, Some(stop), 600),
        fired_event(stop),
        heard_key(f7, false, None, 650),
    ];
    let mut times = vec![200, 600, 600, 650];
    // The repeat's press is out, and where it was bounds the hotkey's;
    // its event stands.
    assert_eq!(same_press(&mut sent, &mut times, 100, stop), Some(1));
    assert_eq!(
        shown_sent(&sent),
        ["45 true false", "Fired(ToggleRecording)", "65 false false"]
    );
    assert_eq!(times, [200, 600, 650]);
    // A firing heard before the hotkey's own time is another press.
    let mut sent = vec![heard_key(f7, true, Some(stop), 50), fired_event(stop)];
    let mut times = vec![50, 50];
    assert_eq!(same_press(&mut sent, &mut times, 100, stop), None);
    assert_eq!(sent.len(), 2);
    // Another action's firing is not this one's.
    let mut sent = vec![fired_event(Action::ToggleClicking)];
    let mut times = vec![600];
    assert_eq!(same_press(&mut sent, &mut times, 100, stop), None);
}

#[test]
fn the_recordings_press_goes_before_the_controllers_event() {
    let stop = Action::ToggleRecording;
    let mut sent = vec![
        fired_event(stop),
        heard_key(45, true, None, 0),
        heard_key(65, true, Some(stop), 0),
        heard_key(65, false, None, 0),
    ];
    press_before_its_event(&mut sent, stop);
    assert_eq!(
        shown_sent(&sent),
        [
            "45 true false",
            "65 true true",
            "Fired(ToggleRecording)",
            "65 false false"
        ]
    );
    // Already in order: left alone.
    press_before_its_event(&mut sent, stop);
    assert_eq!(
        shown_sent(&sent)[1..3],
        ["65 true true", "Fired(ToggleRecording)"]
    );
}

#[test]
fn a_hotkeys_press_never_goes_after_where_its_repeat_fired() {
    let stop = Action::ToggleRecording;
    let binding = Binding::parse("F7").unwrap();
    let (f7, x) = (binding.key().code(), 45);
    let press = || heard_key(f7, true, Some(stop), 100);
    // In one tick: F7's repeat fired (taken out at index 0), then X, then
    // F7 up. By the tick alone it would go before F7's release, after X.
    let mut sent = vec![
        heard_key(x, true, None, 100),
        heard_key(x, false, None, 100),
        heard_key(f7, false, None, 100),
    ];
    let firing = |latest| Firing {
        press: press(),
        at: 100,
        latest,
    };
    place(&mut sent, &[100; 3], firing(0), binding);
    assert_eq!(shown_sent(&sent)[0], format!("{f7} true true"));
    // With no bound, the tick's rule stands.
    let mut sent = vec![
        heard_key(x, true, None, 100),
        heard_key(f7, false, None, 100),
    ];
    place(&mut sent, &[100; 2], firing(2), binding);
    assert_eq!(shown_sent(&sent)[1], format!("{f7} true true"));
}
