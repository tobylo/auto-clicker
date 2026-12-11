//! A recording's side on the message thread (#142): what raw input says
//! while one runs, as core's [`Heard`], tagged with the recording's id.
//!
//! The reader says which recording runs, as it says what the keyboard is
//! watched for; while one does, the keyboard and the mouse are read
//! ([`raw_input`]), and what the user holds is read from the system's key
//! state at its start and after every reset. Keys and buttons are each
//! event's own; the wheel goes in whole notches, its remainder kept for the
//! next turn of the same recording. What the program sent is never heard
//! (decision 8): the caller drops a marked event whole.
//!
//! Before each event of the user's goes the pointer's position
//! ([`Recording::place`], WN09c): where its message says the pointer was,
//! which is where the events before it left it, since Windows moves the
//! pointer for an event only after posting the event. So a move takes the
//! position of the next event, a click with no motion its own, and a click
//! that came with motion the next event's, which playback sends before the
//! click. An unchanged position is not sent again: a game that puts a
//! shown pointer back in the middle after each move then gets its moves
//! played as recorded.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use auto_clicker_core::input::{Button, Held, Key};
use auto_clicker_core::message::Quoted;
use auto_clicker_core::recording::{Heard, HeldNow, KeyInput, Layout, Point, PointerSource};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_DECIMAL, VK_LBUTTON, VK_MBUTTON, VK_NUMPAD0, VK_RBUTTON, VK_XBUTTON1,
    VK_XBUTTON2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP, RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_BUTTON_5_UP,
    RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP, RI_MOUSE_MIDDLE_BUTTON_DOWN,
    RI_MOUSE_MIDDLE_BUTTON_UP, RI_MOUSE_RIGHT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_UP,
    RI_MOUSE_WHEEL,
};

use super::{down_as_break, layouts_give, moves, virtual_key};
use crate::delivery::foreground_takes_input;
use crate::output::keys::{self, Code};
use crate::output::received_key;
use crate::pointer::{Placed, Read};
use crate::raw_input::{self, Holder, RawMouse};
use crate::watchdog::Table;

/// Where what a recording heard goes, with the recording's id: to the
/// runtime's reader, or a test.
pub type RecordSink = Arc<dyn Fn(u64, Recorded) + Send + Sync>;

/// What the thread says of a recording.
pub enum Recorded {
    /// Heard, from input at this instant: before it was handed on when the
    /// thread was busy.
    Heard(Heard, Instant),
    /// Raw input could not be registered for it: it records nothing.
    Lost(Quoted),
}

/// A turn of one wheel notch, in the units raw input reports.
const WHEEL_DELTA: i32 = 120;

/// Each button: its down and up flags in a raw mouse event, as output
/// sends them (X buttons 1 and 2 are back and forward), and its virtual
/// key. In this order, each event's transitions are heard.
const BUTTONS: [(u32, u32, Button, u16); 5] = [
    (
        RI_MOUSE_LEFT_BUTTON_DOWN,
        RI_MOUSE_LEFT_BUTTON_UP,
        Button::Left,
        VK_LBUTTON,
    ),
    (
        RI_MOUSE_RIGHT_BUTTON_DOWN,
        RI_MOUSE_RIGHT_BUTTON_UP,
        Button::Right,
        VK_RBUTTON,
    ),
    (
        RI_MOUSE_MIDDLE_BUTTON_DOWN,
        RI_MOUSE_MIDDLE_BUTTON_UP,
        Button::Middle,
        VK_MBUTTON,
    ),
    (
        RI_MOUSE_BUTTON_4_DOWN,
        RI_MOUSE_BUTTON_4_UP,
        Button::Side,
        VK_XBUTTON1,
    ),
    (
        RI_MOUSE_BUTTON_5_DOWN,
        RI_MOUSE_BUTTON_5_UP,
        Button::Extra,
        VK_XBUTTON2,
    ),
];

/// The recording this thread reads for, while raw input is registered for
/// it; dropping it lets go of the registration.
pub(super) struct Recording {
    pub(super) id: u64,
    sink: RecordSink,
    /// The wheel's turn short of a whole notch.
    rest: i32,
    /// What the next position is sent against.
    mark: Mark,
}

/// What a position is sent against: the last one sent, and the user's
/// last event, whose time the next position goes at.
#[derive(Clone, Default)]
pub(super) struct Mark {
    /// The last position sent, and the screens it was placed on.
    placed: Option<(Point, Arc<Layout>)>,
    /// The tick count of the user's last event, since the pointer was last
    /// read hidden.
    last_event: Option<u32>,
    /// Whether the pairing was broken (a hidden pointer, lost input, a
    /// display notice) since a position last showed: until one shows, an
    /// event with no position does not stand before the next.
    broken: bool,
    /// The display notices read until the pointer was last read: a
    /// position read after another goes at its own event's time, since the
    /// pointer may have been put elsewhere as the screens changed.
    notice: Option<u64>,
}

impl Recording {
    /// Reads raw input for recording `id` from now on, sent to `window`;
    /// what the user holds comes first ([`Recording::held`]). When Windows
    /// refuses, says so instead, and reads nothing.
    pub(super) fn start(id: u64, sink: RecordSink, window: HWND) -> Option<Recording> {
        if let Err(err) = raw_input::claim(Holder::Recording, window) {
            let why = format!("raw input refused the mouse and keyboard: {err}");
            sink(id, Recorded::Lost(why.into()));
            return None;
        }
        Some(Recording {
            id,
            sink,
            rest: 0,
            mark: Mark::after(crate::screens::notices()),
        })
    }

    /// Its id and where what it heard goes, to send once the thread's
    /// state is let go of.
    pub(super) fn sender(&self) -> (u64, RecordSink) {
        (self.id, Arc::clone(&self.sink))
    }

    /// What a mouse event of the user's says: its motion first, then its
    /// buttons, then its wheel's whole notches.
    pub(super) fn mouse(&mut self, mouse: &RawMouse) -> Vec<Heard> {
        let mut heard = Vec::new();
        if let Some((dx, dy)) = mouse.motion.filter(|&moved| moved != (0, 0)) {
            heard.push(Heard::Motion { dx, dy });
        }
        let flags = u32::from(mouse.buttons);
        heard.extend(buttons(flags));
        if flags & RI_MOUSE_WHEEL != 0 {
            heard.extend(self.turn(mouse.wheel));
        }
        heard
    }

    /// Input may have gone unheard: what it knew of the last event and
    /// position is forgotten, so the next position goes at its own event's
    /// time.
    pub(super) fn unheard(&mut self) {
        self.mark = Mark {
            broken: true,
            ..Mark::default()
        };
    }

    /// The position `read` before the user's event at tick count `tick`,
    /// and the tick count of the event before it, whose time it goes at
    /// ([`Mark::place`]); none where it goes at its own event's time. A
    /// read that cannot be placed sends nothing and forgets nothing of the
    /// last position sent: the next goes after this event.
    pub(super) fn place(&mut self, read: Read, tick: u32) -> Option<(Heard, Option<u32>)> {
        let read = match read {
            Read::Shown(placed) => Some(placed),
            Read::Hidden => None,
            Read::Unplaced => {
                self.mark.passed(tick);
                return None;
            }
        };
        self.mark.read_on(read.as_ref());
        let before = self.mark.event_before();
        self.mark.followed_by(tick);
        self.mark.place(read).map(|heard| (heard, before))
    }

    /// The whole notches a turn of the wheel by `by` makes, with what was
    /// left of the last; what falls short is kept for the next.
    fn turn(&mut self, by: i16) -> Option<Heard> {
        let turned = self.rest.saturating_add(i32::from(by));
        let notches = turned / WHEEL_DELTA;
        self.rest = turned % WHEEL_DELTA;
        (notches != 0).then_some(Heard::Wheel(notches))
    }

    /// What the user holds now: at the start, and after a reset.
    pub(super) fn held(own: &Table) -> Heard {
        Heard::Held(held(own))
    }

    /// `read`, with every key it holds unsure: the recorder keeps them as
    /// it heard them.
    pub(super) fn unsure(read: Heard) -> Heard {
        match read {
            Heard::Held(HeldNow { down, mut unsure }) => {
                unsure.extend(down);
                Heard::Held(HeldNow {
                    down: Vec::new(),
                    unsure,
                })
            }
            other => other,
        }
    }
}

impl Mark {
    /// What the first position is sent against, `notice` display notices
    /// read when the recording starts: a notice before it shows breaks the
    /// pairing as any notice does.
    pub(super) fn after(notice: u64) -> Mark {
        Mark {
            notice: Some(notice),
            ..Mark::default()
        }
    }

    /// The tick count of the user's event before the one being handled,
    /// the time a position before that one goes at: none, for its own
    /// event's time, before the first, after the pointer was read hidden,
    /// so that the first position after it is not stamped right after the
    /// moves made while it was, and after input went unheard.
    pub(super) fn event_before(&self) -> Option<u32> {
        self.last_event
    }

    /// The pointer was `read`: read after a display notice the last read
    /// came before, the event before is forgotten.
    fn read_on(&mut self, read: Option<&Placed>) {
        let Some(read) = read else {
            return;
        };
        if self.notice.is_some_and(|notice| notice != read.notice) {
            self.last_event = None;
            self.broken = true;
        }
        self.notice = Some(read.notice);
    }

    /// The user's event at `tick` was heard with no position: the next one
    /// goes at its time, unless the pairing was broken (a hidden pointer,
    /// lost input, a display notice), which only a shown position mends.
    fn passed(&mut self, tick: u32) {
        if !self.broken {
            self.last_event = Some(tick);
        }
    }

    /// The user's event at `tick` was heard: the next one's position goes
    /// at its time.
    pub(super) fn followed_by(&mut self, tick: u32) {
        self.last_event = Some(tick);
    }

    /// The position `point` on `on` was sent.
    pub(super) fn sent(&mut self, point: Point, on: &Arc<Layout>) {
        self.placed = Some((point, Arc::clone(on)));
    }

    /// The position `read`, to go before the event being handled; `None`
    /// where the last one sent was. A pointer that is hidden or cannot be
    /// read (`None`) is forgotten, with the event before it, so the first
    /// read after it is sent, at its own event's time.
    pub(super) fn place(&mut self, read: Option<Placed>) -> Option<Heard> {
        let Some(Placed { point, on, notice }) = read else {
            self.placed = None;
            self.last_event = None;
            self.broken = true;
            return None;
        };
        self.broken = false;
        let same =
            |(last, screens): &(Point, Arc<Layout>)| *last == point && Arc::ptr_eq(screens, &on);
        if self.placed.as_ref().is_some_and(same) {
            return None;
        }
        self.sent(point, &on);
        Some(position(Placed { point, on, notice }))
    }
}

/// What the recording hears of the pointer `read`.
pub(super) fn position(read: Placed) -> Heard {
    let Placed { point, on, .. } = read;
    Heard::Position {
        point,
        by: PointerSource::Windows,
        on,
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        raw_input::release(Holder::Recording);
    }
}

/// The buttons' transitions a raw mouse event's `flags` report, in
/// [`BUTTONS`]' order, each one's press before its release.
fn buttons(flags: u32) -> impl Iterator<Item = Heard> {
    BUTTONS.into_iter().flat_map(move |(down, up, button, _)| {
        let press = (flags & down != 0).then(|| Heard::Key(KeyInput::press(button.code())));
        let release = (flags & up != 0).then(|| Heard::Key(KeyInput::release(button.code())));
        press.into_iter().chain(release)
    })
}

/// The codes of every key and button the user holds, as the system's key
/// state says: never one the program holds (the watchdog's table). Only
/// keys raw input reads back as themselves count (not Zenkaku/Hankaku,
/// which comes as F24). One that shares its virtual key with another
/// (Enter and keypad Enter; Home, End, the arrows, Page Up and Down,
/// Insert and Delete and their keypad keys) is unsure while that virtual
/// key is down, since the state cannot say which is: the recorder keeps
/// what it heard of it. A keypad key held with NumLock on is down under its
/// own virtual key ([`number_key`]), so it is sure. See [`held_in`] and
/// [`sure_of`] for when the state cannot be read or trusted.
fn held(own: &Table) -> HeldNow {
    held_in(own, foreground_takes_input())
}

/// [`held`], `observable` saying whether the key state can be read: with
/// an elevated window in front, or the input desktop elsewhere, it reads
/// every key up whatever is held, so every key and button is unsure and
/// stays as it was heard.
fn held_in(own: &Table, observable: bool) -> HeldNow {
    let readable: Vec<Key> = keys::sendable().filter(|&key| read_back(key)).collect();
    let keys: Vec<(Key, u16)> = readable
        .iter()
        .filter_map(|&key| Some((key, virtual_key(key)?)))
        .collect();
    // A key the layout gives no virtual key (one raw input reads by its
    // scan code) has no state to read.
    let unmapped: Vec<u16> = readable
        .iter()
        .filter(|&&key| virtual_key(key).is_none())
        .map(|key| key.code())
        .collect();
    if !observable {
        let buttons = BUTTONS.iter().map(|&(_, _, button, _)| button.code());
        return HeldNow {
            down: Vec::new(),
            unsure: keys
                .iter()
                .map(|(key, _)| key.code())
                .chain(unmapped)
                .chain(buttons)
                .collect(),
        };
    }
    let mut sharing: BTreeMap<u16, usize> = BTreeMap::new();
    for &(_, vk) in &keys {
        let count = sharing.entry(vk).or_default();
        *count = count.saturating_add(1);
    }
    let alone = |vk: u16| sharing.get(&vk) == Some(&1);
    // Each key held, and whether the state is sure it is that key.
    let (sure, unsure): (Vec<_>, Vec<_>) = keys
        .iter()
        .filter_map(|&(key, vk)| sure_of(key, vk, alone(vk)).map(|sure| (key, sure)))
        .filter(|&(key, _)| !owes(own, key))
        .partition(|&(_, sure)| sure);
    let buttons = BUTTONS
        .iter()
        .filter(|&&(_, _, button, vk)| down(vk) && !own.owes(Held::Button(button)))
        .map(|&(_, _, button, _)| button.code());
    HeldNow {
        down: sure
            .iter()
            .map(|(key, _)| key.code())
            .chain(buttons)
            .collect(),
        unsure: unsure
            .iter()
            .map(|(key, _)| key.code())
            .chain(unmapped)
            .collect(),
    }
}

/// Whether `key` (of virtual key `vk`, `alone` when no other key has it)
/// is held, and the state is sure of it (`Some(true)`), held or not and it
/// cannot tell (`Some(false)`), or up (`None`). A key the installed layouts
/// give different virtual keys is never sure: the state is read in the
/// window in front's layout, which may not be this thread's. A keypad key
/// held under NumLock, and Pause held with Ctrl (Break), are sure under
/// their other virtual key.
fn sure_of(key: Key, vk: u16, alone: bool) -> Option<bool> {
    if moves(&layouts_give(key)) {
        return Some(false);
    }
    if number_key(key).is_some_and(down) || down_as_break(key) {
        return Some(true);
    }
    down(vk).then_some(alone)
}

/// The virtual key a keypad key is down under while NumLock is on, by its
/// code: `VK_NUMPAD0` to `VK_NUMPAD9`, and `VK_DECIMAL` for the dot.
fn number_key(key: Key) -> Option<u16> {
    let digit = match key.code() {
        82 => 0,
        79..=81 => key.code() - 78,
        75..=77 => key.code() - 71,
        71..=73 => key.code() - 64,
        83 => return Some(VK_DECIMAL),
        _ => return None,
    };
    Some(VK_NUMPAD0 + digit)
}

/// Whether the program holds `key`, as the watchdog's table says: itself,
/// or a key output sends by the same code (Zenkaku/Hankaku goes as F24's
/// scan code), which the state shows as `key`.
fn owes(own: &Table, key: Key) -> bool {
    let sent_as = keys::code(key);
    own.owes(Held::Key(key))
        || keys::sendable()
            .filter(|&other| other != key && keys::code(other) == sent_as)
            .any(|other| own.owes(Held::Key(other)))
}

/// Whether raw input reports `key` as itself.
fn read_back(key: Key) -> bool {
    match keys::code(key) {
        Some(Code::Scan { scan, extended }) => received_key(scan, extended, 0) == Some(key),
        Some(Code::Virtual(_)) => true,
        None => false,
    }
}

/// Whether the key state says `vk` is down. Asked before the table: the
/// program marks a key before it presses it.
#[allow(unsafe_code)]
fn down(vk: u16) -> bool {
    // SAFETY: plain call. The high bit says the key is down.
    unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
}

#[cfg(test)]
mod tests;
