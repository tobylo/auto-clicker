//! What a recording hears on the message thread. The device tests read
//! raw input from what they send into the WN01 VM's desktop, behind a
//! window of their own, so no key reaches anything else; they take turns
//! with the hotkeys' tests:
//!
//! ```text
//! scripts/windows-vm/vm run --timeout 900 --workdir 'C:\work\<dir>' -- cargo test --locked -p auto-clicker-backend-windows hotkeys:: -- --ignored --test-threads=1 --skip a_real_mouses_motion_is_heard_as_relative_motion
//! ```
//!
//! `a_real_mouses_motion_is_heard_as_relative_motion` needs the owner to
//! move a real mouse, so it runs alone on the PC (`scripts/windows-pc/pc run`).

use std::sync::{Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use auto_clicker_core::hotkeys::{Action, Bindings, HotkeyEvent, Watching};
use auto_clicker_core::input::{Key, PressState};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_MOVE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GIDC_REMOVAL, WM_INPUT, WM_INPUT_DEVICE_CHANGE};

use auto_clicker_core::recording::{Output, Rect};

use super::*;
use crate::desktop::{self, Front};
use crate::hotkeys::tests::{TURN, own, rare, reads};
use crate::hotkeys::{HotkeyReading, RecordSink, Sink};
use crate::message_thread::MessageThread;
use crate::message_thread::tests::{ARRIVAL, JOIN, started};
use crate::output::MARKER;
use crate::output::keys::{Code, code};

/// A recording, its id, and nothing claimed: its drop lets go of nothing.
fn recording() -> Recording {
    let sink: RecordSink = Arc::new(|_, _| {});
    Recording {
        id: 1,
        sink,
        rest: 0,
        mark: Mark::default(),
    }
}

fn mouse(buttons: u32, wheel: i16, motion: Option<(i32, i32)>) -> RawMouse {
    RawMouse {
        buttons: u16::try_from(buttons).unwrap(),
        wheel,
        motion,
        marked: false,
    }
}

fn press(button: Button) -> Heard {
    Heard::Key(KeyInput::press(button.code()))
}

fn release(button: Button) -> Heard {
    Heard::Key(KeyInput::release(button.code()))
}

#[test]
fn a_mouse_event_is_heard_motion_first_then_its_buttons_then_whole_notches() {
    let mut recording = recording();
    let all = RI_MOUSE_LEFT_BUTTON_UP | RI_MOUSE_RIGHT_BUTTON_DOWN | RI_MOUSE_BUTTON_4_DOWN;
    let heard = recording.mouse(&mouse(all | RI_MOUSE_WHEEL, 240, Some((3, -2))));
    let wanted = [
        Heard::Motion { dx: 3, dy: -2 },
        release(Button::Left),
        press(Button::Right),
        press(Button::Side),
        Heard::Wheel(2),
    ];
    assert!(heard == wanted, "{}", heard.len());
    let back = recording.mouse(&mouse(
        RI_MOUSE_BUTTON_5_DOWN | RI_MOUSE_BUTTON_5_UP,
        0,
        None,
    ));
    assert!(back == [press(Button::Extra), release(Button::Extra)]);
    // An absolute move, or none: no motion.
    assert!(recording.mouse(&mouse(0, 0, Some((0, 0)))).is_empty());
}

/// A position read at (`x`, `y`) on `screens`.
fn read_at(x: u32, y: u32, screens: &Arc<Layout>) -> Option<Placed> {
    Some(Placed {
        point: Point { x, y },
        on: Arc::clone(screens),
        notice: 0,
    })
}

/// The pointer read showing at (`x`, `y`) on `screens`.
fn shown_at(x: u32, y: u32, screens: &Arc<Layout>) -> Read {
    Read::Shown(read_at(x, y, screens).unwrap())
}

/// Where a position heard says the pointer was.
fn at(heard: Option<Heard>) -> Option<(u32, u32)> {
    match heard? {
        Heard::Position { point, by, .. } => {
            assert_eq!(by, PointerSource::Windows);
            Some((point.x, point.y))
        }
        _ => panic!("not a position"),
    }
}

fn one_screen() -> Arc<Layout> {
    let rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    Arc::new(Layout::new(vec![Output::new(rect, 1000).unwrap()]).unwrap())
}

#[test]
fn a_position_is_sent_when_it_changed_and_after_the_pointer_was_hidden() {
    let (screens, other) = (one_screen(), one_screen());
    let mut mark = Mark::default();
    assert_eq!(at(mark.place(read_at(5, 6, &screens))), Some((5, 6)));
    // Where the last one was: not again.
    assert_eq!(at(mark.place(read_at(5, 6, &screens))), None);
    assert_eq!(at(mark.place(read_at(7, 6, &screens))), Some((7, 6)));
    // The same point on screens read again goes with them.
    assert_eq!(at(mark.place(read_at(7, 6, &other))), Some((7, 6)));
    // Hidden: none, and the next shown goes even where the last one was.
    assert_eq!(at(mark.place(None)), None);
    assert_eq!(at(mark.place(read_at(7, 6, &other))), Some((7, 6)));
    // One sent by another path counts as the last.
    mark.sent(Point { x: 1, y: 1 }, &other);
    assert_eq!(at(mark.place(read_at(1, 1, &other))), None);
}

#[test]
fn a_position_goes_at_the_time_of_the_event_before_its_own() {
    let screens = one_screen();
    let mut recording = recording();
    let before = |placed: Option<(Heard, Option<u32>)>| placed.map(|(_, before)| before);
    // The first: at its own event's time.
    let first = recording.place(shown_at(1, 1, &screens), 500);
    assert_eq!(before(first), Some(None));
    let second = recording.place(shown_at(2, 1, &screens), 530);
    assert_eq!(before(second), Some(Some(500)));
    // Unchanged, so nothing sent, but its event still counts.
    let unchanged = recording.place(shown_at(2, 1, &screens), 560);
    assert_eq!(before(unchanged), None);
    let last = recording.place(shown_at(3, 1, &screens), 900);
    assert_eq!(before(last), Some(Some(560)));
}

#[test]
fn after_input_went_unheard_a_position_goes_at_its_own_event() {
    let screens = one_screen();
    let mut recording = recording();
    assert!(recording.place(shown_at(1, 1, &screens), 500).is_some());
    recording.unheard();
    // Sent though unchanged, at its own event's time.
    let (_, before) = recording.place(shown_at(1, 1, &screens), 900).unwrap();
    assert_eq!(before, None);
}

#[test]
fn the_first_position_after_a_display_notice_goes_at_its_own_event() {
    // So a pointer put elsewhere as the screens changed, even if they came
    // back as they were, is not credited to the event before.
    let screens = one_screen();
    let after_notice = |x| {
        let mut placed = read_at(x, 1, &screens).unwrap();
        placed.notice = 1;
        Read::Shown(placed)
    };
    let mut recording = recording();
    assert!(recording.place(shown_at(1, 1, &screens), 500).is_some());
    let (_, before) = recording.place(after_notice(2), 2_000).unwrap();
    assert_eq!(before, None);
    let (_, before) = recording.place(after_notice(3), 2_030).unwrap();
    assert_eq!(before, Some(2_000));
}

#[test]
fn a_fresh_recordings_first_event_with_no_position_stands_before_the_next() {
    // A moving click whose read failed: the next position goes after it,
    // so playback can put the pointer there before the press.
    let screens = one_screen();
    let mut recording = recording();
    assert!(recording.place(Read::Unplaced, 500).is_none());
    let (_, before) = recording.place(shown_at(4, 4, &screens), 600).unwrap();
    assert_eq!(before, Some(500));
    // After lost input, not so: the first shown goes at its own event.
    recording.unheard();
    assert!(recording.place(Read::Unplaced, 700).is_none());
    let (_, before) = recording.place(shown_at(5, 4, &screens), 800).unwrap();
    assert_eq!(before, None);
}

#[test]
fn a_display_notice_before_a_fresh_recordings_first_position_breaks_the_pairing() {
    let screens = one_screen();
    let mut fresh = recording();
    fresh.mark = Mark::after(0);
    assert!(fresh.place(Read::Unplaced, 500).is_none());
    let mut placed = read_at(4, 4, &screens).unwrap();
    placed.notice = 1;
    let (_, before) = fresh.place(Read::Shown(placed), 900).unwrap();
    assert_eq!(before, None);
}

#[test]
fn a_read_that_cannot_be_placed_keeps_the_last_position_sent() {
    // Input from before a display notice's reading: nothing is sent, the
    // pointer is not taken for hidden, and the next read where the last
    // one was sends nothing again.
    let screens = one_screen();
    let mut recording = recording();
    assert!(recording.place(shown_at(4, 4, &screens), 500).is_some());
    assert!(recording.place(Read::Unplaced, 530).is_none());
    assert!(recording.place(shown_at(4, 4, &screens), 560).is_none());
    // The next one sent goes after the event that could not be placed.
    let (_, before) = recording.place(shown_at(5, 4, &screens), 600).unwrap();
    assert_eq!(before, Some(560));
    // After a hidden pointer, one that cannot be placed mends nothing: the
    // first shown goes at its own event.
    assert!(recording.place(Read::Hidden, 700).is_none());
    assert!(recording.place(Read::Unplaced, 730).is_none());
    let (_, before) = recording.place(shown_at(6, 4, &screens), 2_000).unwrap();
    assert_eq!(before, None);
}

#[test]
fn the_first_position_after_the_pointer_was_hidden_goes_at_its_own_event() {
    // So it never covers a move made while the pointer was hidden.
    let screens = one_screen();
    let mut recording = recording();
    assert!(recording.place(shown_at(1, 1, &screens), 500).is_some());
    // A move while hidden, then the pointer shows again much later.
    assert!(recording.place(Read::Hidden, 530).is_none());
    let (_, before) = recording.place(shown_at(1, 1, &screens), 2_000).unwrap();
    assert_eq!(before, None);
    let (_, before) = recording.place(shown_at(4, 1, &screens), 2_030).unwrap();
    assert_eq!(before, Some(2_000));
}

#[test]
fn a_keypad_key_is_down_under_its_number_while_numlock_is_on() {
    let number = |name| number_key(Key::from_name(name).unwrap());
    let digits = [
        "kp0", "kp1", "kp2", "kp3", "kp4", "kp5", "kp6", "kp7", "kp8", "kp9",
    ];
    for (n, name) in (0..).zip(digits) {
        assert_eq!(number(name), Some(VK_NUMPAD0 + n), "{name}");
    }
    assert_eq!(number("kpdot"), Some(VK_DECIMAL));
    for name in ["home", "kpminus", "kpplus", "kpenter", "7"] {
        assert_eq!(number(name), None, "{name}");
    }
}

#[test]
fn a_key_output_sends_by_anothers_code_counts_as_held_by_the_program() {
    let table = Table::private();
    let (f24, zenkaku) = (Key::from_name("f24").unwrap(), Key::new(85).unwrap());
    assert!(!owes(&table, f24));
    // Output sends Zenkaku/Hankaku as F24's scan code: the state shows F24.
    table.press(Held::Key(zenkaku));
    assert!(owes(&table, f24));
    table.press(Held::Key(f24));
    assert!(owes(&table, f24));
    // Another key is not the program's.
    assert!(!owes(&table, Key::from_name("f23").unwrap()));
}

#[test]
fn with_the_key_state_out_of_reach_every_key_and_button_is_unsure() {
    let held = held_in(&Table::private(), false);
    assert!(held.down.is_empty());
    for code in [
        key_code("f24"),
        key_code("a"),
        Button::Left.code(),
        Button::Extra.code(),
    ] {
        assert!(held.unsure.contains(&code), "{code}");
    }
}

#[test]
fn a_read_taken_while_input_waited_presses_nothing() {
    let read = Heard::Held(HeldNow {
        down: vec![1, 2],
        unsure: vec![3],
    });
    let Heard::Held(held) = Recording::unsure(read) else {
        panic!("not a held state");
    };
    assert!(held.down.is_empty());
    assert_eq!(held.unsure, [3, 1, 2]);
}

#[test]
fn a_key_with_no_virtual_key_is_always_unsure() {
    // Which keys have none follows the layout: on a US one, the IME keys
    // and Yen (Katakana is 93).
    let held = held_in(&Table::private(), true);
    let unmapped = keys::sendable().filter(|&key| read_back(key) && virtual_key(key).is_none());
    for key in unmapped {
        assert!(held.unsure.contains(&key.code()), "{:?}", held.unsure);
        assert!(!held.down.contains(&key.code()));
    }
}

#[test]
fn the_wheel_keeps_what_falls_short_of_a_notch_either_way() {
    let mut recording = recording();
    let turn =
        |recording: &mut Recording, by: i16| recording.mouse(&mouse(RI_MOUSE_WHEEL, by, None));
    assert!(turn(&mut recording, 60).is_empty());
    assert!(turn(&mut recording, 60) == [Heard::Wheel(1)]);
    assert!(turn(&mut recording, -90).is_empty());
    assert!(turn(&mut recording, 30).is_empty());
    assert!(turn(&mut recording, -150) == [Heard::Wheel(-1)]);
    assert!(turn(&mut recording, -90) == [Heard::Wheel(-1)]);
    // A turn without the wheel's flag is no turn.
    assert!(recording.mouse(&mouse(0, 120, None)).is_empty());
}

/// What the thread said to a test, in order.
enum Got {
    Hotkey(HotkeyEvent),
    Heard(u64, Heard),
    Lost(u64),
}

/// A key's press or release, for a test's message: its code alone.
fn shown(got: &Got) -> String {
    match got {
        Got::Hotkey(event) => format!("{event:?}"),
        Got::Heard(id, Heard::Key(input)) => format!("{id}: {input:?}"),
        Got::Heard(id, Heard::Motion { dx, dy }) => format!("{id}: motion {dx} {dy}"),
        Got::Heard(id, Heard::Wheel(notches)) => format!("{id}: wheel {notches}"),
        Got::Heard(id, Heard::Position { point, .. }) => {
            format!("{id}: at {} {}", point.x, point.y)
        }
        Got::Heard(id, Heard::Held(held)) => {
            format!("{id}: held {:?}, unsure {:?}", held.down, held.unsure)
        }
        Got::Lost(id) => format!("{id}: lost"),
    }
}

/// Both sinks into one channel, so the test sees their order.
fn sinks() -> (Sink, RecordSink, mpsc::Receiver<Got>) {
    let (said, got) = mpsc::channel();
    let hotkeys = Mutex::new(said.clone());
    let sink: Sink = Arc::new(move |event| {
        let _ = hotkeys.lock().unwrap().send(Got::Hotkey(event));
    });
    let recording = Mutex::new(said);
    let record: RecordSink = Arc::new(move |id, recorded| {
        let got = match recorded {
            Recorded::Heard(heard, _) => Got::Heard(id, heard),
            Recorded::Lost(_) => Got::Lost(id),
        };
        let _ = recording.lock().unwrap().send(got);
    });
    (sink, record, got)
}

/// What arrives within `within`.
fn arrived(got: &mpsc::Receiver<Got>, within: Duration) -> Vec<Got> {
    let deadline = Instant::now() + within;
    let mut all = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match got.recv_timeout(left) {
            Ok(one) => all.push(one),
            Err(_) => break,
        }
    }
    all
}

/// Waits for the first that `wanted` takes, and what came before it.
fn until(got: &mpsc::Receiver<Got>, wanted: impl Fn(&Got) -> bool) -> Vec<Got> {
    let deadline = Instant::now() + ARRIVAL;
    let mut before = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let one = got.recv_timeout(left).unwrap_or_else(|_| {
            let all: Vec<String> = before.iter().map(shown).collect();
            panic!("never came, after {all:#?}")
        });
        let done = wanted(&one);
        before.push(one);
        if done {
            return before;
        }
    }
}

fn is_held(got: &Got) -> bool {
    matches!(got, Got::Heard(_, Heard::Held(_)))
}

/// The keys and buttons a recording heard among `all`, as `(code, down)`.
fn keys_heard(all: &[Got]) -> Vec<(u16, bool)> {
    all.iter()
        .filter_map(|got| match got {
            Got::Heard(_, Heard::Key(input)) => Some((input.code, input.pressed)),
            _ => None,
        })
        .collect()
}

fn key_code(name: &str) -> u16 {
    Key::from_name(name).unwrap().code()
}

/// Who sends an event: the program, with its marker, or another program.
#[derive(Clone, Copy)]
enum By {
    Program,
    Another,
}

impl By {
    fn extra(self) -> usize {
        match self {
            By::Program => usize::try_from(MARKER).unwrap(),
            By::Another => 0,
        }
    }
}

/// A key as its scan code (with the extended flag) or virtual key gives it.
fn key_input(key: Code, state: PressState, by: By) -> INPUT {
    let up = match state {
        PressState::Down => 0,
        PressState::Up => KEYEVENTF_KEYUP,
    };
    let (vk, scan, flags) = match key {
        Code::Scan { scan, extended } => {
            let extended = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
            (0, u16::from(scan), KEYEVENTF_SCANCODE | extended)
        }
        Code::Virtual(vk) => (vk, 0, 0),
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags | up,
                dwExtraInfo: by.extra(),
                ..KEYBDINPUT::default()
            },
        },
    }
}

/// F24 down and up.
fn f24_tap(by: By) -> [INPUT; 2] {
    [
        key_input(F24, PressState::Down, by),
        key_input(F24, PressState::Up, by),
    ]
}

/// A mouse event: `flags`, with `amount` as the move right or the turn.
fn mouse_input(flags: u32, amount: i32, by: By) -> INPUT {
    let moves = flags == MOUSEEVENTF_MOVE;
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: if moves { amount } else { 0 },
                mouseData: if moves { 0 } else { amount.cast_unsigned() },
                dwFlags: flags,
                dwExtraInfo: by.extra(),
                ..MOUSEINPUT::default()
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    assert_eq!(sent(inputs), inputs.len(), "Windows refused input");
}

/// Sends `inputs` from a cleanup guard: a release Windows refuses there
/// must not panic again while a failed test unwinds.
fn send_up(inputs: &[INPUT]) {
    let _ = sent(inputs);
}

/// How many of `inputs` Windows took.
#[allow(unsafe_code)]
fn sent(inputs: &[INPUT]) -> usize {
    let count = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
    let size = i32::try_from(size_of::<INPUT>()).unwrap_or(i32::MAX);
    // SAFETY: `count` fully set `INPUT`s of their own size.
    let taken = unsafe { SendInput(count, inputs.as_ptr(), size) };
    usize::try_from(taken).unwrap_or(0)
}

/// F24, a key nothing in the VM uses.
const F24: Code = Code::Scan {
    scan: 0x76,
    extended: false,
};

/// Clicks `front` until it is the window in front: a first click can
/// miss (seen twice in a run right after the VM booted).
fn bring_to_front(front: &Front) {
    let deadline = Instant::now() + ARRIVAL;
    while !front.in_front() {
        assert!(Instant::now() < deadline, "the test window is not in front");
        desktop::click(front.area().centre(), desktop::Button::Left).unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A message thread reading `rare()`'s hotkeys, with a window of the
/// test's own in front (turning hotkeys off when `no_hotkeys`), and the
/// recording `id` read for once its held state came.
struct Reading {
    _front: Front,
    reading: HotkeyReading,
    thread: MessageThread,
    record: RecordSink,
    got: mpsc::Receiver<Got>,
}

impl Reading {
    fn start(no_hotkeys: bool, id: Option<u64>) -> Reading {
        Reading::with(rare(), no_hotkeys, id)
    }

    fn with(bindings: Bindings, no_hotkeys: bool, id: Option<u64>) -> Reading {
        let front = Front::open(no_hotkeys).unwrap();
        bring_to_front(&front);
        let (thread, _) = started();
        let (sink, record, got) = sinks();
        let reading = thread.remote().read_hotkeys(bindings, own(), sink).unwrap();
        // The triggers, and that Windows took the hotkeys.
        until(&got, |got| {
            matches!(got, Got::Hotkey(HotkeyEvent::Status(_)))
        });
        let started = Reading {
            _front: front,
            reading,
            thread,
            record,
            got,
        };
        if let Some(id) = id {
            started.record(Some(id));
            until(&started.got, is_held);
        }
        started
    }

    fn record(&self, id: Option<u64>) {
        let recording = id.map(|id| (id, Arc::clone(&self.record)));
        self.reading.record(recording).unwrap();
    }

    fn end(self) {
        drop(self.reading);
        self.thread.quit_and_join(JOIN).unwrap();
    }
}

fn stops(actions: &[Action]) -> Watching {
    Watching {
        release: false,
        stops: actions.to_vec(),
    }
}

#[test]
#[ignore = "reads raw input on a message thread: run in the WN01 VM through `vm run`"]
fn a_recording_reads_the_keyboard_and_mouse_until_it_ends_whatever_the_hotkeys_read() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, None);
    reads(0);
    // The recording reads both, and the hotkeys letting go leave them.
    reading.record(Some(1));
    reads(2);
    reading
        .reading
        .watch(stops(&[Action::ToggleRecording]))
        .unwrap();
    reading.record(None);
    reads(1);
    reading.reading.watch(Watching::default()).unwrap();
    reads(0);
    // The recording letting go leaves the hotkeys' keyboard.
    reading
        .reading
        .watch(stops(&[Action::ToggleClicking]))
        .unwrap();
    reads(1);
    reading.record(Some(2));
    until(&reading.got, |got| {
        matches!(got, Got::Heard(2, Heard::Held(_)))
    });
    reads(2);
    reading.reading.watch(Watching::default()).unwrap();
    // Once the thread has read what came before, both are still read.
    reading
        .thread
        .remote()
        .post(
            WM_INPUT_DEVICE_CHANGE,
            usize::try_from(GIDC_REMOVAL).unwrap(),
            0,
        )
        .unwrap();
    until(&reading.got, |got| {
        matches!(got, Got::Heard(2, Heard::Held(_)))
    });
    assert_eq!(super::super::tests::raw_registrations(), 2);
    reading.record(None);
    reads(0);
    // A reader that ends takes its recording's with it.
    reading.record(Some(3));
    reads(2);
    reading.end();
    reads(0);
}

#[test]
#[ignore = "sends input into the desktop: run in the WN01 VM through `vm run`"]
fn a_recording_hears_the_users_input_and_never_the_programs() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, Some(5));
    send(&f24_tap(By::Program));
    send(&[
        mouse_input(MOUSEEVENTF_MOVE, 7, By::Program),
        mouse_input(MOUSEEVENTF_WHEEL, 120, By::Program),
    ]);
    // And as the program sends them: a key and a click at the pointer, on
    // the test's own window.
    let mut output = crate::output::Output::open();
    let f24_key = Key::from_name("f24").unwrap();
    output.press_key(f24_key).unwrap();
    output.release_key(f24_key).unwrap();
    output.press_button(Button::Left).unwrap();
    output.release_button(Button::Left).unwrap();
    drop(output);
    // Another program's input counts as the user's.
    send(&f24_tap(By::Another));
    send(&[
        mouse_input(MOUSEEVENTF_MOVE, 5, By::Another),
        mouse_input(MOUSEEVENTF_WHEEL, 60, By::Another),
        mouse_input(MOUSEEVENTF_WHEEL, 60, By::Another),
    ]);
    let all = arrived(&reading.got, Duration::from_millis(500));
    let f24 = key_code("f24");
    let shown_all: Vec<String> = all.iter().map(shown).collect();
    assert_eq!(
        keys_heard(&all),
        [(f24, true), (f24, false)],
        "{shown_all:#?}"
    );
    let moves: Vec<(i32, i32)> = all
        .iter()
        .filter_map(|got| match got {
            Got::Heard(5, Heard::Motion { dx, dy }) => Some((*dx, *dy)),
            _ => None,
        })
        .collect();
    assert_eq!(moves, [(5, 0)], "{shown_all:#?}");
    let wheel = all
        .iter()
        .filter(|got| matches!(got, Got::Heard(5, Heard::Wheel(_))))
        .count();
    assert_eq!(wheel, 1, "{shown_all:#?}");
    assert!(all.iter().all(|got| matches!(got, Got::Heard(5, _))));
    // The program's key releases had what is held read again.
    assert!(all.iter().any(is_held), "{shown_all:#?}");
    // Once it ends, nothing is heard.
    reading.record(None);
    reads(0);
    send(&f24_tap(By::Another));
    let after = arrived(&reading.got, Duration::from_millis(300));
    assert!(
        after.is_empty(),
        "{:?}",
        after.iter().map(shown).collect::<Vec<_>>()
    );
    reading.end();
}

/// Ctrl, Alt and Shift by scan code, and F22, `rare`'s recording hotkey.
const CHORD: [u16; 4] = [0x1d, 0x38, 0x2a, 0x6d];

/// Taps `rare`'s recording hotkey, every key let go at once.
fn tap_recording_hotkey() {
    let _up = LetGo;
    let mut tap: Vec<(u16, bool)> = CHORD.iter().map(|&scan| (scan, true)).collect();
    tap.extend(CHORD.iter().rev().map(|&scan| (scan, false)));
    desktop::keys(&tap).unwrap();
}

/// Lets go of [`CHORD`] when dropped, so a test that fails leaves nothing
/// down.
struct LetGo;

impl Drop for LetGo {
    fn drop(&mut self) {
        let up: Vec<(u16, bool)> = CHORD.iter().map(|&scan| (scan, false)).collect();
        let _ = desktop::keys(&up);
    }
}

/// The recording heard the hotkey's press as the press that fired it,
/// after its chord went down and before any of it came up, and once; the
/// hotkey's event came after it.
fn fired_as_its_press(all: &[Got]) {
    let shown_all: Vec<String> = all.iter().map(shown).collect();
    let f22 = key_code("f22");
    let firing = KeyInput::press(f22).firing(Action::ToggleRecording);
    let at = all
        .iter()
        .position(|got| matches!(got, Got::Heard(9, Heard::Key(input)) if *input == firing))
        .unwrap_or_else(|| panic!("no firing press in {shown_all:#?}"));
    let stop = |got: &Got| {
        matches!(
            got,
            Got::Hotkey(HotkeyEvent::Fired(Action::ToggleRecording))
        )
    };
    let fired = all
        .iter()
        .position(stop)
        .unwrap_or_else(|| panic!("no hotkey in {shown_all:#?}"));
    assert!(at < fired, "{shown_all:#?}");
    // Fired once, by whichever path heard it.
    assert_eq!(
        all.iter().filter(|got| stop(got)).count(),
        1,
        "{shown_all:#?}"
    );
    let before = keys_heard(&all[..at]);
    let after = keys_heard(&all[at + 1..]);
    assert_eq!(before.len(), 3, "{shown_all:#?}");
    assert!(before.iter().all(|&(_, down)| down), "{shown_all:#?}");
    // The chord's releases, and the test's letting go of it again.
    assert!(after.iter().all(|&(_, down)| !down), "{shown_all:#?}");
    // The tap's own releases come first, before the test lets go again.
    let mut tapped: Vec<u16> = after.iter().take(4).map(|&(code, _)| code).collect();
    tapped.sort_unstable();
    let mut chord: Vec<u16> = ["leftctrl", "leftalt", "leftshift", "f22"]
        .map(key_code)
        .to_vec();
    chord.sort_unstable();
    assert_eq!(tapped, chord, "{shown_all:#?}");
}

/// What arrives up to the hotkey's event, and for a while after.
fn through_the_hotkey(got: &mpsc::Receiver<Got>) -> Vec<Got> {
    let mut all = until(got, |got| matches!(got, Got::Hotkey(HotkeyEvent::Fired(_))));
    all.extend(arrived(got, Duration::from_millis(300)));
    all
}

#[test]
#[ignore = "presses a hotkey in the desktop: run in the WN01 VM through `vm run`"]
fn a_hotkey_reaches_the_recording_as_the_press_that_fired_it_before_its_event() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, Some(9));
    tap_recording_hotkey();
    fired_as_its_press(&through_the_hotkey(&reading.got));
    reading.end();
}

#[test]
#[ignore = "presses a hotkey in the desktop behind a window that turns hotkeys off: run in the WN01 VM through `vm run`"]
fn behind_a_window_that_turns_hotkeys_off_the_stop_is_heard_as_the_press_that_fired_it() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(true, Some(9));
    reading
        .reading
        .watch(stops(&[Action::ToggleRecording]))
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    tap_recording_hotkey();
    let all = through_the_hotkey(&reading.got);
    fired_as_its_press(&all);
    // Heard once, by raw input alone.
    let fires = all
        .iter()
        .filter(|got| matches!(got, Got::Hotkey(HotkeyEvent::Fired(_))))
        .count();
    assert_eq!(fires, 1, "fired twice");
    reading.end();
}

#[test]
#[ignore = "holds a key in the desktop: run in the WN01 VM through `vm run`"]
fn what_the_user_holds_is_read_at_the_start_and_again_after_a_device_goes() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let f24 = key_code("f24");
    let _up = F24Up;
    let reading = Reading::start(false, None);
    send(&[key_input(F24, PressState::Down, By::Another)]);
    reading.record(Some(4));
    let at_start = until(&reading.got, is_held);
    let held_at = |all: &[Got]| match all.last() {
        Some(Got::Heard(4, Heard::Held(held))) => held.down.clone(),
        _ => panic!("no held state"),
    };
    assert_eq!(held_at(&at_start), [f24]);
    send(&[key_input(F24, PressState::Up, By::Another)]);
    until(
        &reading.got,
        |got| matches!(got, Got::Heard(4, Heard::Key(input)) if input.code == f24 && !input.pressed),
    );
    // A keyboard or a mouse went: read again, F24 up now.
    reading
        .thread
        .remote()
        .post(
            WM_INPUT_DEVICE_CHANGE,
            usize::try_from(GIDC_REMOVAL).unwrap(),
            0,
        )
        .unwrap();
    let again = until(&reading.got, is_held);
    assert_eq!(held_at(&again), Vec::<u16>::new());
    reading.end();
}

/// Keypad 7 as Windows gives it with NumLock on: `VK_NUMPAD7`, which
/// Windows maps to keypad 7's scan code; NumLock itself is left alone.
const NUMPAD7: Code = Code::Virtual(windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_NUMPAD7);

/// Lets go of its key when dropped, unless disarmed.
struct KeyUp(Option<Code>);

impl KeyUp {
    fn new(key: Code) -> KeyUp {
        KeyUp(Some(key))
    }

    /// The key came up as it should: nothing to let go of.
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for KeyUp {
    fn drop(&mut self) {
        if let Some(key) = self.0 {
            send_up(&[key_input(key, PressState::Up, By::Another)]);
        }
    }
}

/// The last held state among `all`, for recording `id`, without the keys
/// the layout gives no virtual key, which are always unsure.
fn last_held(all: &[Got], id: u64) -> HeldNow {
    match all.last() {
        Some(Got::Heard(heard_for, Heard::Held(held))) if *heard_for == id => {
            let mapped = |code: &u16| Key::new(*code).is_none_or(|key| virtual_key(key).is_some());
            HeldNow {
                down: held.down.iter().copied().filter(mapped).collect(),
                unsure: held.unsure.iter().copied().filter(mapped).collect(),
            }
        }
        _ => panic!("no held state"),
    }
}

#[test]
#[ignore = "holds a keypad key in the desktop: run in the WN01 VM through `vm run`"]
fn a_keypad_key_held_with_numlock_on_is_read_as_held() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _up = KeyUp::new(NUMPAD7);
    let reading = Reading::start(false, None);
    send(&[key_input(NUMPAD7, PressState::Down, By::Another)]);
    reading.record(Some(3));
    let held = last_held(&until(&reading.got, is_held), 3);
    let (kp7, home) = (key_code("kp7"), key_code("home"));
    assert_eq!((held.down, held.unsure), (vec![kp7], Vec::new()));
    assert!(home != kp7);
    reading.end();
}

#[test]
#[ignore = "holds Enter in the desktop: run in the WN01 VM through `vm run`"]
fn a_key_that_shares_its_virtual_key_is_unsure_with_its_twin() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let enter = Code::Scan {
        scan: 0x1c,
        extended: false,
    };
    let _up = KeyUp::new(enter);
    let reading = Reading::start(false, None);
    send(&[key_input(enter, PressState::Down, By::Another)]);
    reading.record(Some(3));
    let held = last_held(&until(&reading.got, is_held), 3);
    let mut unsure = held.unsure.clone();
    unsure.sort_unstable();
    assert_eq!(held.down, Vec::<u16>::new());
    assert_eq!(unsure, [key_code("enter"), key_code("kpenter")]);
    reading.end();
}

#[test]
#[ignore = "holds a key and a button the program says it holds: run in the WN01 VM through `vm run`"]
fn what_the_program_holds_is_never_read_as_the_users() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let _up = F24Up;
    let f24 = Key::from_name("f24").unwrap();
    let front = Front::open(false).unwrap();
    bring_to_front(&front);
    send(&[key_input(F24, PressState::Down, By::Another)]);
    let (thread, _) = started();
    let (sink, record, got) = sinks();
    let table = own();
    table.press(Held::Key(f24));
    let reading = thread
        .remote()
        .read_hotkeys(rare(), Arc::clone(&table), sink)
        .unwrap();
    until(&got, |got| {
        matches!(got, Got::Hotkey(HotkeyEvent::Status(_)))
    });
    reading.record(Some((3, record))).unwrap();
    let held = last_held(&until(&got, is_held), 3);
    assert!(!held.down.contains(&f24.code()), "{:?}", held.down);
    drop(reading);
    thread.quit_and_join(JOIN).unwrap();
    drop(front);
}

#[test]
#[ignore = "reads raw input on a message thread: run in the WN01 VM through `vm run`"]
fn one_recording_after_another_reads_for_the_second_with_the_mouse() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, Some(1));
    reading.record(Some(2));
    until(&reading.got, |got| {
        matches!(got, Got::Heard(2, Heard::Held(_)))
    });
    reads(2);
    send(&[mouse_input(MOUSEEVENTF_MOVE, 5, By::Another)]);
    until(&reading.got, |got| {
        matches!(got, Got::Heard(2, Heard::Motion { .. }))
    });
    reading.end();
}

/// Lets go of the left button when dropped.
struct LeftUp;

impl Drop for LeftUp {
    fn drop(&mut self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::MOUSEEVENTF_LEFTUP;
        send_up(&[mouse_input(MOUSEEVENTF_LEFTUP, 0, By::Another)]);
    }
}

#[test]
#[ignore = "sends input into the desktop: run in the WN01 VM through `vm run`"]
fn a_held_read_after_the_programs_release_comes_after_what_was_queued_with_it() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::MOUSEEVENTF_LEFTDOWN;
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, Some(6));
    let _up = LeftUp;
    let f23 = Code::Scan {
        scan: 0x6e,
        extended: false,
    };
    // One batch, all queued before the thread reads the first: the
    // program lets go of F23, then the user taps F24 and holds Left.
    let [f24_down, f24_up] = f24_tap(By::Another);
    send(&[
        key_input(f23, PressState::Up, By::Program),
        f24_down,
        f24_up,
        mouse_input(MOUSEEVENTF_LEFTDOWN, 0, By::Another),
    ]);
    let (f24, left) = (key_code("f24"), Button::Left.code());
    let mut all = until(
        &reading.got,
        |got| matches!(got, Got::Heard(6, Heard::Key(input)) if input.code == left),
    );
    all.extend(arrived(&reading.got, Duration::from_millis(300)));
    let shown_all: Vec<String> = all.iter().map(shown).collect();
    assert_eq!(
        keys_heard(&all),
        [(f24, true), (f24, false), (left, true)],
        "{shown_all:#?}"
    );
    // No held read shows Left down before its press was heard, and one
    // came after the program's release.
    let pressed_at = all
        .iter()
        .position(|got| matches!(got, Got::Heard(6, Heard::Key(input)) if input.code == left))
        .unwrap();
    let early = all[..pressed_at]
        .iter()
        .any(|got| matches!(got, Got::Heard(_, Heard::Held(held)) if held.down.contains(&left)));
    assert!(!early, "{shown_all:#?}");
    assert!(all.iter().any(is_held), "{shown_all:#?}");
    reading.end();
}

#[test]
#[ignore = "reads raw input on a message thread: run in the WN01 VM through `vm run`"]
fn an_event_that_cannot_be_read_has_what_is_held_read_again() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, Some(4));
    // A `WM_INPUT` with no raw input behind it.
    reading.thread.remote().post(WM_INPUT, 0, 0).unwrap();
    until(&reading.got, |got| {
        matches!(got, Got::Heard(4, Heard::Held(_)))
    });
    reading.end();
}

/// Lets go of F24 when dropped.
struct F24Up;

impl Drop for F24Up {
    fn drop(&mut self) {
        send_up(&[key_input(F24, PressState::Up, By::Another)]);
    }
}

#[test]
#[ignore = "reads raw input on a message thread: run in the WN01 VM through `vm run`"]
fn a_recording_that_ended_without_its_post_stops_reading_at_the_next_event() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, Some(6));
    reads(2);
    // The end, as a post that never arrived leaves it.
    if let Some(wish) = reading.thread.remote().wanted().reader.as_mut() {
        wish.recording = None;
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(super::super::tests::raw_registrations(), 2);
    send(&f24_tap(By::Another));
    reads(0);
    let after = arrived(&reading.got, Duration::from_millis(300));
    assert!(
        after.is_empty(),
        "{:?}",
        after.iter().map(shown).collect::<Vec<_>>()
    );
    // A start whose post has not arrived yet: an event the hotkeys read
    // meanwhile starts nothing, so nothing queued before it reaches it.
    reading
        .reading
        .watch(stops(&[Action::ToggleClicking]))
        .unwrap();
    reads(1);
    let record = Arc::clone(&reading.record);
    if let Some(wish) = reading.thread.remote().wanted().reader.as_mut() {
        wish.recording = Some((8, record));
    }
    send(&f24_tap(By::Another));
    let after = arrived(&reading.got, Duration::from_millis(300));
    assert!(
        after.iter().all(|got| matches!(got, Got::Hotkey(_))),
        "{:?}",
        after.iter().map(shown).collect::<Vec<_>>()
    );
    reads(1);
    // Its post starts it.
    reading.record(Some(8));
    until(&reading.got, is_held);
    reads(2);
    // The reader gone, its post lost: the next event ends it, keyboard
    // and all.
    reading.thread.remote().wanted().reader = None;
    send(&f24_tap(By::Another));
    reads(0);
    reading.end();
}

/// Keys that act on Windows itself and take the foreground, as output's
/// sweep leaves them out.
const NOT_SWEPT: [&str; 3] = ["sysrq", "leftmeta", "rightmeta"];

/// Keys without a name the sweep sends too: Zenkaku/Hankaku, the IME keys,
/// Hangeul, Hanja and Yen, which raw input reports with no virtual key.
/// The other unnamed keys launch programs (Calculator, Mail, the browser)
/// or act on the machine (Power, Sleep), so they are left out.
const UNNAMED_SWEPT: [u16; 8] = [85, 90, 91, 92, 93, 122, 123, 124];

/// Sends `key` as a keyboard would, with no marker; the code raw input
/// reads it back as. A key sent as another's scan code is read back as
/// that one (Zenkaku/Hankaku as F24).
fn tap(key: Key, state: PressState) -> u16 {
    let code = code(key).unwrap();
    send(&[key_input(code, state, By::Another)]);
    let heard_as = match code {
        Code::Scan { scan, extended } => crate::output::received_key(scan, extended, 0),
        Code::Virtual(_) => Some(key),
    };
    heard_as.unwrap().code()
}

/// Whether the sweep sends `key`.
fn swept(key: Key) -> bool {
    match key.name() {
        Some(name) => !NOT_SWEPT.contains(&name),
        None => UNNAMED_SWEPT.contains(&key.code()),
    }
}

/// Lock keys are tapped twice, so each ends as it started.
fn taps(key: Key) -> usize {
    match key.name() {
        Some("capslock" | "numlock" | "scrolllock") => 2,
        _ => 1,
    }
}

#[test]
#[ignore = "sends every key into a window of its own: run in the WN01 VM through `vm run`"]
fn every_key_the_program_can_send_is_heard_as_itself_in_raw_input() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, Some(8));
    let keys: Vec<Key> = keys::sendable().filter(|&key| swept(key)).collect();
    let mut sent = Vec::new();
    for &key in &keys {
        for _ in 0..taps(key) {
            // Let go of it only if the test fails before its release.
            let mut held = KeyUp::new(code(key).unwrap());
            sent.push((tap(key, PressState::Down), true));
            sent.push((tap(key, PressState::Up), false));
            held.disarm();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let all = arrived(&reading.got, Duration::from_millis(1000));
    let heard = keys_heard(&all);
    // What the test sent may be shown; what else was heard (someone
    // typing meanwhile) is only counted. Each event heard matches one
    // event sent, once.
    let mut unmatched = sent.clone();
    let mut extra = 0usize;
    for event in &heard {
        match unmatched.iter().position(|sent| sent == event) {
            Some(at) => {
                unmatched.remove(at);
            }
            None => extra += 1,
        }
    }
    println!(
        "{} keys swept; missed {unmatched:?}; {extra} extra",
        keys.len()
    );
    assert!(
        heard == sent,
        "missed {unmatched:?}; {extra} extra; {}",
        differs(&heard, &sent)
    );
    reading.end();
}

#[test]
#[ignore = "needs the owner to move a real mouse: run on the owner's PC through `pc run`"]
fn a_real_mouses_motion_is_heard_as_relative_motion() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    // No window of the test's own in front: raw input reads the mouse
    // behind any window, and the owner's moving it would take the click
    // that brings one forward.
    let (thread, _) = started();
    let (sink, record, got) = sinks();
    let reading = thread.remote().read_hotkeys(rare(), own(), sink).unwrap();
    until(&got, |got| {
        matches!(got, Got::Hotkey(HotkeyEvent::Status(_)))
    });
    reading.record(Some((11, record))).unwrap();
    until(&got, is_held);
    println!("move the mouse now, for up to a minute");
    // Nothing here injects motion: what comes is the mouse's own.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut moves = 0u32;
    let mut travelled = 0i64;
    while moves < 50 && Instant::now() < deadline {
        if let Ok(Got::Heard(11, Heard::Motion { dx, dy })) =
            got.recv_timeout(Duration::from_millis(100))
        {
            moves += 1;
            travelled += i64::from(dx.abs()) + i64::from(dy.abs());
        }
    }
    println!("{moves} moves, {travelled} counts in all");
    assert!(moves >= 50, "only {moves} relative moves were heard");
    drop(reading);
    thread.quit_and_join(JOIN).unwrap();
}

/// A key a keyboard sends by scan code `scan`, `E0` when `extended`.
const fn scan(scan: u8, extended: bool) -> Code {
    Code::Scan { scan, extended }
}

/// Where `heard` first differs from `wanted`, without the keys heard.
fn differs(heard: &[(u16, bool)], wanted: &[(u16, bool)]) -> String {
    let first = heard
        .iter()
        .zip(wanted)
        .position(|(got, want)| got != want)
        .or((heard.len() != wanted.len()).then(|| heard.len().min(wanted.len())));
    format!(
        "{} keys heard, {} wanted, first different at {first:?}",
        heard.len(),
        wanted.len()
    )
}

/// Sends `modifier` and `key` as [`chord`] does, letting go of both should
/// the send fail before their releases.
fn send_chord(modifier: Code, key: Code) {
    let mut held = (KeyUp::new(modifier), KeyUp::new(key));
    send(&chord(modifier, key));
    held.1.disarm();
    held.0.disarm();
}

/// `key` down and up, between `modifier` down and up, from another program.
fn chord(modifier: Code, key: Code) -> [INPUT; 4] {
    [
        key_input(modifier, PressState::Down, By::Another),
        key_input(key, PressState::Down, By::Another),
        key_input(key, PressState::Up, By::Another),
        key_input(modifier, PressState::Up, By::Another),
    ]
}

#[test]
#[ignore = "sends Alt+PrintScreen and Ctrl+Pause into the desktop: run in the WN01 VM through `vm run`"]
fn alt_printscreen_and_ctrl_pause_are_heard_as_sysrq_and_pause_and_play_back_so() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let reading = Reading::start(false, Some(8));
    let (alt, ctrl) = (scan(0x38, false), scan(0x1d, false));
    let (sysrq, pause) = (
        Key::from_name("sysrq").unwrap(),
        Key::from_name("pause").unwrap(),
    );
    let chords = [(alt, sysrq), (ctrl, pause)];
    // As a keyboard sends them (measured in the WN01 VM): Alt+PrintScreen
    // as a plain 0x54, Ctrl+Pause as Break, E0 46.
    send_chord(alt, scan(0x54, false));
    send_chord(ctrl, scan(0x46, true));
    // As the program sends the keys a recording of them holds.
    for (modifier, key) in chords {
        send_chord(modifier, code(key).unwrap());
    }
    let heard = keys_heard(&arrived(&reading.got, Duration::from_secs(1)));
    let (alt, ctrl) = (key_code("leftalt"), key_code("leftctrl"));
    let once = |modifier: u16, key: Key| {
        [
            (modifier, true),
            (key.code(), true),
            (key.code(), false),
            (modifier, false),
        ]
    };
    let wanted: Vec<(u16, bool)> = [once(alt, sysrq), once(ctrl, pause)].repeat(2).concat();
    // Said without the keys heard: someone typing meanwhile stays out of
    // the test's output.
    assert!(heard == wanted, "{}", differs(&heard, &wanted));
    reading.end();
}
