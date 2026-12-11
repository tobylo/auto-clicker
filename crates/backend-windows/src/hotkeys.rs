//! Hotkeys on the message thread (M5 brief decision 9): `RegisterHotKey`
//! with `MOD_NOREPEAT` for the reader's bindings, and raw keyboard input,
//! registered only while core's [`Registered`] needs it (invariant N5).
//!
//! The runtime's reader asks for its hotkeys and says what the controller
//! wants the keyboard watched for; both are levels in a slot the thread
//! reads when told to, so a request that could not be posted is caught up
//! by the next. Each reader has an id, so the end of a reader that was
//! replaced never removes its replacement's hotkeys.
//!
//! What the hotkeys and the keyboard say goes straight to the reader's
//! sender, in the order the thread hears it, never through the message
//! thread's handler, which can wait seconds on a sleep or a logoff. Events
//! that carry the program's marker are dropped before anything sees them
//! (decision 8), and nothing here logs a key.
//!
//! While a recording runs, the reader also names it, and what raw input
//! says goes to the recording as well ([`recording`]), on the same thread
//! in the same order: each event to the hotkeys first, then to the
//! recording. A press that fires a hotkey reaches the recording as the
//! press that fired it, before the hotkey's event, so the recording leaves
//! the hotkey out.

use std::cell::{Cell, RefCell};
use std::io;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use auto_clicker_core::controller::Proposal;
use auto_clicker_core::hotkeys::{
    Action, Binding, Bindings, HotkeyEvent, HotkeyStatus, Keyboard, Modifier, NotRegistered,
    Registered, Triggers, Unregistered, Watching,
};
use auto_clicker_core::input::{Held, Key};
use auto_clicker_core::log;
use auto_clicker_core::recording::{Heard, KeyInput};
use windows_sys::Win32::Foundation::{
    ERROR_HOTKEY_ALREADY_REGISTERED, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayoutList, HKL, MAPVK_VSC_TO_VK_EX, MOD_ALT, MOD_CONTROL,
    MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, MapVirtualKeyExW, RegisterHotKey, VK_CANCEL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, EVENT_SYSTEM_DESKTOPSWITCH, GIDC_REMOVAL, GetMessageTime, GetQueueStatus, MSG,
    PM_REMOVE, PeekMessageW, PostQuitMessage, QS_HOTKEY, QS_RAWINPUT, WINEVENT_OUTOFCONTEXT,
    WM_APP, WM_HOTKEY, WM_INPUT, WM_INPUT_DEVICE_CHANGE, WM_QUIT,
};

use crate::message_thread::Remote;
use crate::output::keys::{self, Code, code};
use crate::pointer;
use crate::raw_input::{self, Holder, Raw, RawKey, Unread};
use crate::watchdog::Table;

mod place;
mod rebind;
mod recording;

use place::Spot;
use recording::Recording;
pub use recording::{RecordSink, Recorded};

/// Posted when the slot changed: the thread reads it.
const WM_HOTKEYS_CHANGED: u32 = WM_APP + 5;

/// Gives each reader its id.
static READERS: AtomicU64 = AtomicU64::new(0);

/// What the runtime wants of the thread: the reader whose hotkeys are
/// registered, and what the keyboard is watched for.
#[derive(Default)]
pub(crate) struct Wanted {
    reader: Option<Wish>,
    /// A change whose post Windows refused: no post is on its way for it,
    /// so the message loop catches up after its next message ([`Remote::hotkeys_owed`]).
    missed: bool,
}

/// Where a reader's events go: to the controller, or a test.
pub type Sink = Arc<dyn Fn(HotkeyEvent) + Send + Sync>;

#[derive(Clone)]
struct Wish {
    id: u64,
    bindings: Bindings,
    own: Arc<Table>,
    send: Sink,
    watching: Watching,
    /// The recording that runs, if one does, and where what it heard goes.
    recording: Option<(u64, RecordSink)>,
    /// Bindings a save would bind, to register beside these ([`rebind`]).
    proposal: Option<Proposal>,
}

/// One reader's hotkeys, registered on the message thread while this
/// lives.
pub struct HotkeyReading {
    remote: Remote,
    id: u64,
}

impl Remote {
    /// Registers `bindings` as hotkeys on the message thread, in place of
    /// any earlier reader's; what they do, and what the keyboard read for
    /// them says, goes to `send`. Their triggers and whether Windows took
    /// them come first. `own` is the table of what the program holds down,
    /// whose keys the key state is never read for.
    ///
    /// # Errors
    /// The window is gone, or Windows refused the post (its queue is full).
    pub fn read_hotkeys(
        &self,
        bindings: Bindings,
        own: Arc<Table>,
        send: Sink,
    ) -> io::Result<HotkeyReading> {
        let id = READERS.fetch_add(1, Ordering::Relaxed);
        let reading = HotkeyReading {
            remote: self.clone(),
            id,
        };
        self.want(|wanted| {
            wanted.reader = Some(Wish {
                id,
                bindings,
                own,
                send,
                watching: Watching::default(),
                recording: None,
                proposal: None,
            });
        })?;
        Ok(reading)
    }

    /// Changes what the runtime wants of the thread, and posts to wake it.
    /// A post Windows refused (its queue is full) is caught up after the
    /// thread's next message, so the change is never left waiting for
    /// another; only a window that is gone takes nothing. The slot stays
    /// locked until the refusal is marked, as [`crate::slot::Slot::give`]
    /// keeps its own: the thread cannot drain its queue and go idle in
    /// between without seeing the mark.
    ///
    /// # Errors
    /// Either refusal, as the post's.
    fn want(&self, change: impl FnOnce(&mut Wanted)) -> io::Result<()> {
        let mut wanted = self.wanted();
        change(&mut wanted);
        let posted = self.post(WM_HOTKEYS_CHANGED, 0, 0);
        if posted
            .as_ref()
            .is_err_and(|err| err.kind() != io::ErrorKind::NotConnected)
        {
            wanted.missed = true;
        }
        posted
    }

    fn wanted(&self) -> MutexGuard<'_, Wanted> {
        self.hotkeys()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// What the message loop owes the hotkeys between messages
    /// ([`crate::message_thread`]): a change whose post Windows refused.
    pub(crate) fn hotkeys_owed(&self) -> Option<u32> {
        self.wanted().missed.then_some(WM_HOTKEYS_CHANGED)
    }
}

impl HotkeyReading {
    /// The controller now wants the keyboard read for `watching`.
    ///
    /// # Errors
    /// The window is gone, or Windows refused the post, which the thread
    /// catches up after its next message ([`Remote::want`]).
    pub fn watch(&self, watching: Watching) -> io::Result<()> {
        self.change(|wish| wish.watching = watching)
    }

    /// Changes this reader's wish, unless another reader took over.
    fn change(&self, change: impl FnOnce(&mut Wish)) -> io::Result<()> {
        self.remote.want(|wanted| {
            if let Some(wish) = wanted.reader.as_mut().filter(|wish| wish.id == self.id) {
                change(wish);
            }
        })
    }

    /// The recording with this id runs now, and what raw input says goes
    /// to `sink`; or, with `None`, no recording runs.
    ///
    /// # Errors
    /// The window is gone, or Windows refused the post, which the thread
    /// catches up after its next message; a recording that ended stops
    /// reading at the next raw event before that, which checks.
    pub fn record(&self, recording: Option<(u64, RecordSink)>) -> io::Result<()> {
        self.change(|wish| wish.recording = recording)
    }

    /// Registers `proposal`'s bindings beside these, which keep working,
    /// and says whether Windows took them all ([`HotkeyEvent::Reserved`]);
    /// with `None`, lets go of what the last proposal registered.
    ///
    /// # Errors
    /// The window is gone, or Windows refused the post, which the thread
    /// catches up after its next message.
    pub fn propose(&self, proposal: Option<Proposal>) -> io::Result<()> {
        self.change(|wish| wish.proposal = proposal)
    }

    /// Takes `proposal`'s bindings in place of these, from the reservation
    /// that holds them: the old ones no longer bound go, and the triggers
    /// and what Windows refused come as from a new registration. Bindings
    /// no reservation holds are registered then.
    ///
    /// # Errors
    /// The window is gone, or Windows refused the post, which the thread
    /// catches up after its next message.
    pub fn commit(&self, proposal: Proposal) -> io::Result<()> {
        self.change(|wish| {
            wish.bindings = proposal.bindings;
            if wish.proposal.map(|held| held.operation) == Some(proposal.operation) {
                wish.proposal = None;
            }
        })
    }
}

impl Drop for HotkeyReading {
    /// Unregisters the hotkeys, unless another reader took over already.
    fn drop(&mut self) {
        // A window that is gone took the hotkeys with it; a full queue is
        // caught up after the thread's next message.
        let _ = self.remote.want(|wanted| {
            if wanted
                .reader
                .as_ref()
                .is_some_and(|wish| wish.id == self.id)
            {
                wanted.reader = None;
            }
        });
    }
}

/// The hotkeys registered on this thread, for one reader.
struct Active {
    id: u64,
    own: Arc<Table>,
    send: Sink,
    /// The hotkey id Windows reports and the action, for each one it took.
    ids: Vec<(i32, Action)>,
    /// The combination each id was registered with, as Windows took it.
    combinations: Combinations,
    watching: Watching,
    registered: Registered,
    bindings: Bindings,
    /// The recording read for, while one runs.
    recording: Option<Recording>,
    /// A save's bindings, registered beside these ([`rebind`]).
    reserved: Option<rebind::Reserved>,
    /// The last proposal answered: each is answered once.
    proposed: Option<u64>,
}

/// What a step on the active hotkeys says, in order.
enum Said {
    Hotkey(HotkeyEvent),
    Heard(Heard),
    /// The pointer's position before the event being handled: it goes at
    /// the time of the recording's event before, of this tick count
    /// ([`At::After`]), or, with none, at its own event's time.
    Position(Heard, Option<u32>),
}

/// What the thread sends, with where it goes.
enum Sent {
    Hotkey(Sink, HotkeyEvent),
    /// Heard for the recording with this id, from input at this time.
    Heard(RecordSink, u64, Heard, At),
}

/// When what a recording heard happened.
#[derive(Clone, Copy)]
enum At {
    /// At this tick count: its message's time.
    Tick(u32),
    /// At the time of the recording's event of this tick count, the one
    /// before: a position before an event is where the events before it
    /// left the pointer. When what that event was heard as went last, at
    /// its very instant, so the recording's stamps, which never go back,
    /// put the position right after it.
    After(u32),
}

impl Sent {
    /// The press that fired a hotkey, if this is one.
    fn firing(&self) -> Option<Action> {
        match self {
            Sent::Heard(_, _, Heard::Key(input), _) if input.pressed => input.fired,
            _ => None,
        }
    }

    /// Whether it is the hotkey event of `action` firing.
    fn fires(&self, action: Action) -> bool {
        matches!(self, Sent::Hotkey(_, HotkeyEvent::Fired(fired)) if *fired == action)
    }

    /// The key it presses (`true`) or releases (`false`), if it is a key
    /// heard that fired nothing.
    fn key(&self) -> Option<(u16, bool)> {
        match self {
            Sent::Heard(_, _, Heard::Key(input), _) if input.fired.is_none() => {
                Some((input.code, input.pressed))
            }
            _ => None,
        }
    }
}

/// Sends what the thread says, in order.
/// Sends what the thread says, in order; what a recording heard goes with
/// how long ago its input happened, which a busy thread makes more than
/// nothing.
fn deliver(sent: Vec<Sent>) {
    let (now, at) = (tick_now(), Instant::now());
    for sent in sent {
        match sent {
            Sent::Hotkey(send, event) => send(event),
            Sent::Heard(sink, id, heard, time) => {
                let when = stamp(time, id, (now, at), LAST_HEARD.get());
                let (At::Tick(tick) | At::After(tick)) = time;
                LAST_HEARD.set(Some((id, tick, when)));
                sink(id, Recorded::Heard(heard, when));
            }
        }
    }
}

/// When what recording `id` heard at `time` happened, the tick count and
/// the instant being `now`; `last` is what recording went last, the tick
/// count it was at and its instant, which a position after it takes
/// ([`At::After`]).
fn stamp(
    time: At,
    id: u64,
    (tick_now, now): (u32, Instant),
    last: Option<(u64, u32, Instant)>,
) -> Instant {
    let from_tick = |tick| now.checked_sub(age(tick_now, tick)).unwrap_or(now);
    match (time, last) {
        (At::After(tick), Some((recording, went, when))) if recording == id && went == tick => when,
        (At::Tick(tick) | At::After(tick), _) => from_tick(tick),
    }
}

/// How long before `now` the tick count `tick` was, both in
/// milliseconds; nothing for a tick that reads as later.
fn age(now: u32, tick: u32) -> Duration {
    let ago = now.wrapping_sub(tick).cast_signed();
    Duration::from_millis(u64::try_from(ago).unwrap_or(0))
}

/// The tick count now: the clock `MSG::time` counts on.
#[allow(unsafe_code)]
fn tick_now() -> u32 {
    // SAFETY: plain call.
    unsafe { GetTickCount() }
}

impl Active {
    /// What `events` say, each fired hotkey heard by the recording first
    /// as the press of `key` (its binding's key when `None`) that fired it.
    fn fired(&self, events: Vec<HotkeyEvent>, key: Option<u16>) -> Vec<Said> {
        let mut said = Vec::new();
        for event in events {
            if let (HotkeyEvent::Fired(action), Some(_)) = (&event, &self.recording) {
                let code = key.unwrap_or_else(|| self.bindings.binding(*action).key().code());
                said.push(Said::Heard(Heard::Key(
                    KeyInput::press(code).firing(*action),
                )));
            }
            said.push(Said::Hotkey(event));
        }
        said
    }
}

fn hotkeys(events: Vec<HotkeyEvent>) -> Vec<Said> {
    events.into_iter().map(Said::Hotkey).collect()
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
    /// The hook on desktop switches while hotkeys are registered, and the
    /// window it reports to: a handle and a window of this thread.
    static DESKTOP_HOOK: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    /// A held read is owed to the recording ([`owed_reread`]).
    static REREAD: Cell<bool> = const { Cell::new(false) };
    /// The hotkeys are to read the keys again, raw input having been lost
    /// ([`input_lost`]).
    static RESEED: Cell<bool> = const { Cell::new(false) };
    /// The tick count of the input the thread handles now: what it hears
    /// is stamped with it ([`with_active`]).
    static TICK: Cell<u32> = const { Cell::new(0) };
    /// Where the pointer was when the input the thread handles now was
    /// posted: before that input's own move ([`pointer`]).
    static PLACE: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    /// The recording that heard something last, the tick count it was at,
    /// and when that was.
    static LAST_HEARD: Cell<Option<(u64, u32, Instant)>> = const { Cell::new(None) };
}

/// Hears the input desktop switch (to UAC's secure desktop and back, say),
/// which sends no session notice: what the keyboard did meanwhile went
/// there, so the keys followed are forgotten as on a lock. Out of context,
/// so it arrives through this thread's message loop and costs nothing
/// while no switch happens.
#[allow(unsafe_code)]
fn watch_desktop(hwnd: HWND) {
    if DESKTOP_HOOK.get().is_some() {
        return;
    }
    // SAFETY: an out-of-context hook of this thread's, its procedure a
    // plain function; removed in `unwatch_desktop`.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_DESKTOPSWITCH,
            EVENT_SYSTEM_DESKTOPSWITCH,
            null_mut(),
            Some(desktop_switched),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if hook.is_null() {
        log::line(format_args!(
            "auto-clicker: desktop switches cannot be heard: {}",
            io::Error::last_os_error()
        ));
        return;
    }
    DESKTOP_HOOK.set(Some((hook as usize, hwnd as usize)));
}

#[allow(unsafe_code)]
fn unwatch_desktop() {
    if let Some((hook, _)) = DESKTOP_HOOK.take() {
        // SAFETY: the hook `watch_desktop` set on this thread.
        unsafe { UnhookWinEvent(hook as HWINEVENTHOOK) };
    }
}

/// The hook's procedure: Windows calls it on this thread, in its message
/// loop.
#[allow(unsafe_code)]
unsafe extern "system" fn desktop_switched(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _window: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if let Some((_, hwnd)) = DESKTOP_HOOK.get() {
        session_changed(hwnd as HWND);
    }
}

/// The slot changed: registers the wanted reader's hotkeys in place of the
/// old one's, and passes on what the keyboard is watched for.
fn changed(hwnd: HWND, remote: &Remote) {
    deliver(catch_up(hwnd, remote));
}

/// Brings the thread up to the slot, and what that says.
fn catch_up(hwnd: HWND, remote: &Remote) -> Vec<Sent> {
    // Copied out, so registering and logging never hold up a runtime that
    // takes the slot.
    let wish = {
        let mut wanted = remote.wanted();
        wanted.missed = false;
        wanted.reader.clone()
    };
    let current = ACTIVE.with_borrow(|active| active.as_ref().map(|active| active.id));
    if current != wish.as_ref().map(|wish| wish.id) {
        end(hwnd);
        if let Some(wish) = &wish {
            ACTIVE.set(Some(register(hwnd, wish)));
            watch_desktop(hwnd);
        }
    }
    let (watching, recording, wanted) = match wish {
        Some(wish) => {
            let wanted = rebind::Wanted {
                bindings: wish.bindings,
                proposal: wish.proposal,
            };
            (wish.watching, wish.recording, Some(wanted))
        }
        None => (Watching::default(), None, None),
    };
    let mut sent = recording
        .as_ref()
        .map(|&(id, _)| fence(hwnd, id))
        .unwrap_or_default();
    TICK.set(tick_now());
    sent.extend(with_active(hwnd, |active, keyboard| {
        let mut said = match &wanted {
            Some(wanted) => rebind::follow(hwnd, active, wanted, keyboard),
            None => Vec::new(),
        };
        said.extend(record(hwnd, active, recording));
        if active.watching != watching {
            active.watching = watching.clone();
            said.extend(hotkeys(active.registered.watch(watching, keyboard)));
        }
        said
    }));
    sent
}

/// Before recording `id` starts reading: the one read for now, if another,
/// stops, and what is queued is handled for no recording, since it came
/// before the start.
fn fence(hwnd: HWND, id: u64) -> Vec<Sent> {
    let starts = ACTIVE.with_borrow_mut(|active| {
        let Some(active) = active.as_mut() else {
            return false;
        };
        if active
            .recording
            .as_ref()
            .is_some_and(|recording| recording.id == id)
        {
            return false;
        }
        active.recording = None;
        true
    });
    match starts {
        true => drain_timed(hwnd)
            .into_iter()
            .flat_map(|(_, sent)| sent)
            .collect(),
        false => Vec::new(),
    }
}

/// Reads for the recording the reader names, if it is not the one read
/// for already: the old one's registration goes first. A new one hears
/// what the user holds.
fn record(hwnd: HWND, active: &mut Active, wanted: Option<(u64, RecordSink)>) -> Vec<Said> {
    let current = active.recording.as_ref().map(|recording| recording.id);
    if current == wanted.as_ref().map(|&(id, _)| id) {
        return Vec::new();
    }
    active.recording = None;
    let Some((id, sink)) = wanted else {
        return Vec::new();
    };
    active.recording = Recording::start(id, sink, hwnd);
    if active.recording.is_none() {
        return Vec::new();
    }
    let read = Recording::held(&active.own);
    if !queued(QS_HOTKEY) {
        return vec![Said::Heard(read)];
    }
    // A key that went down while the state was read may be a hotkey's,
    // whose press shows only as its WM_HOTKEY: it presses nothing yet, and
    // is read again once the queue is handled. (Raw input is queued here
    // anyway: registering queues each device's arrival.)
    REREAD.set(true);
    vec![Said::Heard(Recording::unsure(read))]
}

/// Stops reading for a reader, or a recording, the slot no longer names: a
/// post that was lost or is still queued, caught up at the next raw event.
/// Readers and recordings are only ever started by their post, so no event
/// queued before it reaches them.
fn stop_behind(hwnd: HWND, remote: &Remote) {
    let wanted = remote
        .hotkeys()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .reader
        .as_ref()
        .map(|wish| Behind {
            id: wish.id,
            recording: wish.recording.as_ref().map(|&(id, _)| id),
            wanted: rebind::Wanted {
                bindings: wish.bindings,
                proposal: wish.proposal,
            },
        });
    let reader_gone = ACTIVE.with_borrow_mut(|active| {
        let Some(active) = active.as_mut() else {
            return false;
        };
        let Some(wanted) = wanted.filter(|wanted| wanted.id == active.id) else {
            return true;
        };
        if active.recording.as_ref().map(|recording| recording.id) != wanted.recording {
            active.recording = None;
        }
        rebind::let_go_behind(hwnd, active, &wanted.wanted);
        false
    });
    if reader_gone {
        end(hwnd);
    }
}

/// What [`stop_behind`] compares the active reader with.
struct Behind {
    id: u64,
    recording: Option<u64>,
    wanted: rebind::Wanted,
}

/// Unregisters every hotkey and stops reading the keyboard: the reader is
/// gone, or the window is.
pub(crate) fn end(hwnd: HWND) {
    unwatch_desktop();
    let Some(mut active) = ACTIVE.take() else {
        return;
    };
    // Its registration goes with it.
    active.recording = None;
    active
        .registered
        .end(&mut RawKeyboard::new(hwnd, &active.own));
    if let Some(reserved) = active.reserved.take() {
        reserved.let_go(hwnd);
    }
    for &(id, _) in &active.ids {
        rebind::unregister(hwnd, id);
    }
}

/// The session was locked, unlocked or switched, the input desktop
/// switched, the system slept or woke, or a keyboard or mouse went away:
/// the keys followed are forgotten (core's [`Registered::session_changed`]),
/// and a recording reads what the user holds again.
pub(crate) fn session_changed(hwnd: HWND) {
    let mut sent = with_active(hwnd, |active, keyboard| {
        input_unheard(active);
        hotkeys(active.registered.session_changed(keyboard))
    });
    sent.extend(owed_reread(hwnd));
    deliver(sent);
}

/// Raw input was lost (Windows would not hand an event over, or a keyboard
/// overran): the recording forgets its last event and reads what is held
/// again, and the hotkeys forget the keys they followed and read them
/// again, both once the input queued now is handled ([`owed_reread`]): a
/// key pressed after the loss and still queued is then heard as pressed,
/// not read as held already, and a hotkey message still queued keeps its
/// pairing with the raw press that came first.
fn input_lost(active: &mut Active) -> Vec<Said> {
    input_unheard(active);
    RESEED.set(true);
    Vec::new()
}

/// What the window answers to a hotkey's or the keyboard's message;
/// `None` for any other message, and `Some(None)` to leave it to
/// `DefWindowProc` after.
pub(crate) fn answer(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<Option<LRESULT>> {
    match message {
        // A key press is never a wake to log (invariant N5).
        WM_HOTKEY => hotkey(hwnd, wparam),
        // Left to the default as well, which frees the event's data.
        WM_INPUT => {
            input(hwnd, lparam);
            return Some(None);
        }
        WM_HOTKEYS_CHANGED => Remote::on_thread(|remote| changed(hwnd, remote)),
        // A keyboard or mouse went away: what it held never comes up.
        WM_INPUT_DEVICE_CHANGE if u32::try_from(wparam) == Ok(GIDC_REMOVAL) => {
            session_changed(hwnd);
        }
        // A device's arrival is queued as raw input too (QS_RAWINPUT), so
        // a held read waiting for the queue to empty is asked again; the
        // message goes on to the default.
        WM_INPUT_DEVICE_CHANGE => {
            deliver(owed_reread(hwnd));
            return None;
        }
        _ => return None,
    }
    Some(Some(0))
}

/// A `WM_HOTKEY` with this id. Raw input already queued goes first: Windows
/// hands a posted hotkey out ahead of input that came before it (the
/// modifiers' downs, an earlier press's releases), and the key state the
/// hotkey reads is newer than all of it. A hotkey that fires never shows
/// its key's press in raw input (measured in the WN01 VM, build
/// 26300.9974), so this never counts the hotkey's own press first.
///
/// What was queued may also hold what came after the hotkey's press (its
/// key's release, its modifiers', later keys): the recording hears the
/// press where it went down, while its modifiers were down and before its
/// key came up ([`place`]), so it leaves the chord out.
#[allow(unsafe_code)]
fn hotkey(hwnd: HWND, id: WPARAM) {
    // SAFETY: plain call; the time of the message this thread took last,
    // the WM_HOTKEY, read before the drain takes others.
    let fired_at = unsafe { GetMessageTime() }.cast_unsigned();
    let fired_place = pointer::message_place();
    let (mut sent, mut times): (Vec<Sent>, Vec<u32>) = drain_timed(hwnd)
        .into_iter()
        .flat_map(|(time, sent)| sent.into_iter().map(move |one| (one, time)))
        .unzip();
    let action = ACTIVE.with_borrow(|active| {
        let active = active.as_ref()?;
        let found = active
            .ids
            .iter()
            .find(|&&(registered, _)| usize::try_from(registered).ok() == Some(id));
        found.map(|&(_, action)| action)
    });
    TICK.set(fired_at);
    PLACE.set(fired_place);
    let mut latest = sent.len();
    let mut fired = match action {
        Some(action) => match same_press(&mut sent, &mut times, fired_at, action) {
            Some(bound) => {
                latest = bound;
                with_active(hwnd, |active, _| press_alone(active, action))
            }
            None => with_active(hwnd, |active, keyboard| {
                let events = active.registered.hotkey(action, keyboard);
                active.fired(events, None)
            }),
        },
        None => Vec::new(),
    };
    // This hotkey's own press stops a recording that runs: one raw input
    // fired earlier had its position read in its own message.
    let stops = before_the_stop(&fired).is_some();
    if let Some(at) = fired.iter().position(|one| one.firing().is_some()) {
        let press = fired.remove(at);
        let firing = Firing {
            press,
            at: fired_at,
            latest,
        };
        place_firing(&mut sent, &times, firing);
    }
    sent.extend(fired);
    if stops {
        let read = pointer::read(PLACE.get(), TICK.get()).shown();
        read_before_the_stop(&mut sent, read);
    }
    // After the press that fired: the hotkey's key is down, and the
    // recording never heard it go down otherwise.
    sent.extend(owed_reread(hwnd));
    deliver(sent);
}

/// The pointer's position once more before the press that stops the
/// recording, so its last move has one (#117): where the `WM_HOTKEY` says
/// the pointer was as the hotkey went down (`read`), at the press's own
/// time. It is sent even where the last position was:
/// what went before the press among the input drained with it is not
/// tracked, and a position at the press's own time covers only a move
/// made within playback's cover window before it.
fn read_before_the_stop(sent: &mut Vec<Sent>, read: Option<pointer::Placed>) {
    let (Some(press), Some(read)) = (before_the_stop(sent), read) else {
        return;
    };
    let Sent::Heard(sink, id, _, At::Tick(at) | At::After(at)) = &sent[press] else {
        return;
    };
    let one = Sent::Heard(
        Arc::clone(sink),
        *id,
        recording::position(read),
        At::Tick(*at),
    );
    sent.insert(press, one);
}

/// Where the read before the stop goes among `sent`: before the last press
/// of the recording hotkey, if one is there. The hotkey's own press goes
/// by its time, after one raw input fired earlier, which stopped the
/// recording already: a read before the later press is then after the
/// stop, where the recording takes nothing.
fn before_the_stop(sent: &[Sent]) -> Option<usize> {
    let stop = Some(Action::ToggleRecording);
    sent.iter().rposition(|one| one.firing() == stop)
}

/// The recording's press of `action` alone: its key repeating while the
/// thread was busy, raw input fired it already from the repeat, and that
/// event stands; the press goes where the hotkey went down.
fn press_alone(active: &Active, action: Action) -> Vec<Said> {
    let press = active.fired(vec![HotkeyEvent::Fired(action)], None);
    press
        .into_iter()
        .filter(|said| matches!(said, Said::Heard(_)))
        .collect()
}

/// The press that fired a hotkey, for the recording: at message time `at`,
/// and no later than index `latest`.
struct Firing {
    press: Sent,
    at: u32,
    latest: usize,
}

/// Puts `firing` among `sent` ([`place`]), before the controller's event.
fn place_firing(sent: &mut Vec<Sent>, times: &[u32], firing: Firing) {
    let bindings = ACTIVE.with_borrow(|active| active.as_ref().map(|active| active.bindings));
    let (Some(bindings), Some(action)) = (bindings, firing.press.firing()) else {
        return;
    };
    place(sent, times, firing, bindings.binding(action));
    press_before_its_event(sent, action);
}

/// Whether raw input among `sent` (heard at `times`) fired `action` from
/// the same press as the `WM_HOTKEY` of time `fired_at`: at that time or
/// later, so from its key repeating. Its raw press for the recording is
/// taken out, and where the first was is given: the hotkey's press goes in
/// by time instead, and no later than that.
fn same_press(
    sent: &mut Vec<Sent>,
    times: &mut Vec<u32>,
    fired_at: u32,
    action: Action,
) -> Option<usize> {
    let since = |time: u32| time.wrapping_sub(fired_at).cast_signed() >= 0;
    let fired = sent
        .iter()
        .zip(times.iter())
        .any(|(one, &time)| one.fires(action) && since(time));
    if !fired {
        return None;
    }
    let raw: Vec<usize> = (0..sent.len())
        .filter(|&at| sent[at].firing() == Some(action) && since(times[at]))
        .collect();
    for &at in raw.iter().rev() {
        sent.remove(at);
        times.remove(at);
    }
    Some(raw.first().copied().unwrap_or(sent.len()))
}

/// Moves the controller's event of `action` firing after the recording's
/// press of it, if it came first: the recorder has the press before the
/// controller hears the hotkey.
fn press_before_its_event(sent: &mut Vec<Sent>, action: Action) {
    let press = sent.iter().position(|one| one.firing() == Some(action));
    let event = sent.iter().position(|one| one.fires(action));
    if let (Some(press), Some(event)) = (press, event)
        && event < press
    {
        let moved = sent.remove(event);
        sent.insert(press, moved);
    }
}

/// Puts `firing`, the press that fired `binding`, where it went down
/// among `sent`, heard at `times` ([`place::spot`]), and before its
/// `latest` index whatever that says.
fn place(sent: &mut Vec<Sent>, times: &[u32], firing: Firing, binding: Binding) {
    let Firing { press, at, latest } = firing;
    let keys: Vec<Option<(u16, bool)>> = sent.iter().map(Sent::key).collect();
    match place::spot(&keys, times, at, binding) {
        Spot::Replace(at) if at < latest => sent[at] = press,
        Spot::Replace(_) => sent.insert(latest, press),
        Spot::Insert(at) => sent.insert(at.min(latest), press),
    }
}

/// A `WM_INPUT`; the window procedure leaves it to `DefWindowProc` after.
#[allow(unsafe_code)]
fn input(hwnd: HWND, lparam: LPARAM) {
    // SAFETY: plain call; the time of this WM_INPUT.
    TICK.set(unsafe { GetMessageTime() }.cast_unsigned());
    PLACE.set(pointer::message_place());
    let mut sent = heard(hwnd, lparam);
    sent.extend(owed_reread(hwnd));
    deliver(sent);
}

/// What a `WM_INPUT` says. A recording the reader no longer names stops
/// reading first, so no event reaches one that ended, and a registration
/// Windows refused to remove is tried again. An event that cannot be read
/// may have changed what is held: a recording reads it again.
fn heard(hwnd: HWND, lparam: LPARAM) -> Vec<Sent> {
    Remote::on_thread(|remote| stop_behind(hwnd, remote));
    raw_input::settle();
    let raw = match raw_input::read(lparam) {
        Ok(Some(raw)) => raw,
        Ok(None) => return Vec::new(),
        Err(Unread) => return with_active(hwnd, |active, _| input_lost(active)),
    };
    with_active(hwnd, |active, keyboard| {
        let mut said = match raw.marked() {
            false => position_before(active),
            true => Vec::new(),
        };
        said.extend(match raw {
            Raw::Key(key) => key_input(active, &key, keyboard),
            Raw::Mouse(mouse) => match &mut active.recording {
                // The program's own is never heard (decision 8), but its
                // button let go has what is held read again, as for a key.
                Some(_) if mouse.marked && mouse.lets_go() => {
                    reread(active);
                    Vec::new()
                }
                Some(recording) if !mouse.marked => recording
                    .mouse(&mouse)
                    .into_iter()
                    .map(Said::Heard)
                    .collect(),
                _ => Vec::new(),
            },
        });
        said
    })
}

/// The pointer's position for the recording, if one runs, to go before
/// an event of the user's: where its message says the pointer was, before
/// the event's own move.
fn position_before(active: &mut Active) -> Vec<Said> {
    let Some(recording) = &mut active.recording else {
        return Vec::new();
    };
    let placed = recording.place(pointer::read(PLACE.get(), TICK.get()), TICK.get());
    placed
        .map(|(heard, before)| Said::Position(heard, before))
        .into_iter()
        .collect()
}

/// Input may have gone unheard: what the recording knew of the last event
/// is forgotten, and what the user holds read again.
fn input_unheard(active: &mut Active) {
    if let Some(recording) = active.recording.as_mut() {
        recording.unheard();
    }
    reread(active);
}

/// What the user holds is to be read again for the recording, if one
/// runs: once the input queued now is handled ([`owed_reread`]), since the
/// key state already shows it.
fn reread(active: &Active) {
    if active.recording.is_some() {
        REREAD.set(true);
    }
}

/// What is owed once no raw input or hotkey is queued, so what the state
/// shows follows what was heard before it: the hotkeys' read of the keys
/// after lost input, and the recording's held read. Until then each raw
/// input message handled (`WM_INPUT`, `WM_INPUT_DEVICE_CHANGE`) asks
/// again. Nothing is taken from the queue here, so hotkeys and input keep
/// the order the loop gives them.
fn owed_reread(hwnd: HWND) -> Vec<Sent> {
    if input_queued() {
        return Vec::new();
    }
    let mut sent = Vec::new();
    if RESEED.replace(false) {
        sent = with_active(hwnd, |active, keyboard| {
            hotkeys(active.registered.session_changed(keyboard))
        });
    }
    sent.extend(owed_held_read(hwnd));
    sent
}

/// The recording's held read, if one is owed ([`owed_reread`]).
fn owed_held_read(hwnd: HWND) -> Vec<Sent> {
    if !REREAD.get() {
        return Vec::new();
    }
    TICK.set(tick_now());
    let read = with_active(hwnd, |active, _| match active.recording {
        Some(_) => vec![Said::Heard(Recording::held(&active.own))],
        None => Vec::new(),
    });
    // A key that went down while the state was read may be a hotkey's,
    // whose press raw input never shows: read again once it is handled.
    if input_queued() {
        return Vec::new();
    }
    REREAD.set(false);
    read
}

/// A key raw input reported, to the hotkeys and then the recording. The
/// program's press is never seen, and its release only tells the hotkeys
/// that whatever the key state said of the key, it is up now; a recording
/// reads what is held again, since a held read may have taken the key for
/// the user's just before the program let it go. A press that fires a stop
/// reaches the recording as the press that fired it.
fn key_input(active: &mut Active, key: &RawKey, keyboard: &mut RawKeyboard<'_>) -> Vec<Said> {
    let &RawKey { code, down, marked } = key;
    if marked {
        if down {
            return Vec::new();
        }
        reread(active);
        return hotkeys(active.registered.own_release(code, keyboard));
    }
    let events = active.registered.key(code, down, keyboard);
    let fires = down
        && events
            .iter()
            .any(|event| matches!(event, HotkeyEvent::Fired(_)));
    if fires {
        return active.fired(events, Some(code));
    }
    let mut said = Vec::new();
    if active.recording.is_some() {
        said.push(Said::Heard(Heard::Key(KeyInput::new(code, down))));
    }
    said.extend(hotkeys(events));
    said
}

/// Whether raw input or a hotkey waits in this thread's queue.
fn input_queued() -> bool {
    queued(QS_RAWINPUT | QS_HOTKEY)
}

/// Whether a message of the `QS_*` kinds `waiting` is in this thread's
/// queue. Takes nothing, and handles no sent message.
#[allow(unsafe_code)]
fn queued(waiting: u32) -> bool {
    // SAFETY: plain call. The high word holds what is in the queue now.
    let status = unsafe { GetQueueStatus(waiting) };
    (status >> 16) & waiting != 0
}

/// Handles every `WM_INPUT` waiting in the queue, in order. Each takes
/// microseconds, so no keyboard outruns the loop; only a program flooding
/// the input stream faster could, which holds up the whole desktop as
/// well. A `WM_QUIT`, which `PeekMessage` takes whatever the filter, is
/// posted again for the thread's loop, which ends on it. What they say
/// is the caller's to send, with each message's time (`MSG::time`, the
/// tick count when its input happened).
#[allow(unsafe_code)]
fn drain_timed(hwnd: HWND) -> Vec<(u32, Vec<Sent>)> {
    let mut sent = Vec::new();
    let mut message = MSG::default();
    loop {
        // SAFETY: `message` is a live, writable `MSG`; only this window's
        // `WM_INPUT` is taken, and `WM_QUIT`.
        let got = unsafe { PeekMessageW(&mut message, hwnd, WM_INPUT, WM_INPUT, PM_REMOVE) };
        if got == 0 {
            return sent;
        }
        if message.message == WM_QUIT {
            // The exit code `PostQuitMessage` put in `wParam`.
            let code = i32::try_from(message.wParam).unwrap_or(i32::MAX);
            // SAFETY: plain call; the thread's loop ends on it.
            unsafe { PostQuitMessage(code) };
            return sent;
        }
        TICK.set(message.time);
        PLACE.set((message.pt.x, message.pt.y));
        sent.push((message.time, heard(hwnd, message.lParam)));
        // SAFETY: the message as Windows queued it; its default handling
        // frees the raw input's data.
        unsafe { DefWindowProcW(hwnd, WM_INPUT, message.wParam, message.lParam) };
    }
}

/// Runs `step` on the active hotkeys; what it says, in order, with where
/// each goes. A recording's events go nowhere once it ended in `step`.
fn with_active(
    hwnd: HWND,
    step: impl FnOnce(&mut Active, &mut RawKeyboard<'_>) -> Vec<Said>,
) -> Vec<Sent> {
    ACTIVE.with_borrow_mut(|active| {
        let Some(active) = active.as_mut() else {
            return Vec::new();
        };
        let own = Arc::clone(&active.own);
        let mut keyboard = RawKeyboard::new(hwnd, &own);
        let said = step(active, &mut keyboard);
        let recording = active.recording.as_ref().map(Recording::sender);
        said.into_iter()
            .filter_map(|said| match said {
                Said::Hotkey(event) => Some(Sent::Hotkey(Arc::clone(&active.send), event)),
                Said::Heard(heard) => {
                    let (id, sink) = recording.as_ref()?;
                    let at = At::Tick(TICK.get());
                    Some(Sent::Heard(Arc::clone(sink), *id, heard, at))
                }
                Said::Position(heard, before) => {
                    let (id, sink) = recording.as_ref()?;
                    let at = before.map_or(At::Tick(TICK.get()), At::After);
                    Some(Sent::Heard(Arc::clone(sink), *id, heard, at))
                }
            })
            .collect()
    })
}

/// Registers each of `wish`'s bindings, and tells its reader the triggers
/// and which Windows refused.
fn register(hwnd: HWND, wish: &Wish) -> Active {
    let mut ids = Vec::new();
    let mut combinations = Vec::new();
    let mut taken = Vec::new();
    let mut refused = Vec::new();
    for (action, binding) in wish.bindings.actions() {
        let live: Vec<i32> = ids.iter().map(|&(id, _)| id).collect();
        let id = rebind::next_id(&live);
        match register_one(hwnd, id, binding) {
            Ok(combination) => {
                ids.push((id, action));
                combinations.push((id, combination));
                taken.push((action, binding));
            }
            Err(why) => refused.push(Unregistered {
                hotkey: binding,
                why,
            }),
        }
    }
    // A refused binding's keys stay refused too: the safe side, should
    // another program's hotkey on it be the user's.
    let triggers = Triggers::bound(&wish.bindings, setting_off);
    (wish.send)(HotkeyEvent::Triggers(triggers));
    let status = if refused.is_empty() {
        HotkeyStatus::Available
    } else {
        HotkeyStatus::Refused(refused)
    };
    (wish.send)(HotkeyEvent::Status(status));
    Active {
        id: wish.id,
        own: Arc::clone(&wish.own),
        send: Arc::clone(&wish.send),
        ids,
        combinations,
        watching: Watching::default(),
        registered: Registered::new(taken, set_off_here),
        bindings: wish.bindings,
        recording: None,
        reserved: None,
        proposed: None,
    }
}

/// Why `binding` is not registered, if it is not:
/// - the installed layouts give its key different virtual keys: raw input
///   matches its stop on this thread's layout alone, so a game with
///   another layout in front that turns the hotkey off would leave it
///   unstoppable;
/// - otherwise, its key shares its virtual key with another key on one
///   layout (Enter and keypad Enter; Home, End, the arrows, Page Up and
///   Down, Insert and Delete and their keypad keys): the hotkey fires from
///   either, and Windows does not say which, so a recording could not tell
///   its press from the other key's (WN09c).
///
/// Every other key a binding can name reads back as itself, Alt+PrintScreen
/// and Ctrl+Pause included (WN09c). Hangeul and Hanja, whose codes from a
/// real keyboard could not be measured, have no name, so no binding names
/// them.
fn not_yet(binding: Binding) -> Option<NotRegistered> {
    let key = binding.key();
    // A key the layouts move first: another key of the other layout then
    // gives its virtual key there, which is not two keys on one layout.
    if moves(&layouts_give(key)) {
        let why = "its key is another key on one of your keyboard layouts";
        return Some(NotRegistered::Failed(why.to_owned().into()));
    }
    shares_its_virtual_key(binding).then_some(NotRegistered::SharesKey)
}

/// Whether another key the program can send gives the virtual key
/// `binding` registers, on this thread's layout or an installed one, with
/// a code of its own, so Windows fires the hotkey from either and raw
/// input reads them as two keys. A key the program sends by its key's own
/// code (Zenkaku/Hankaku as F24) reads back as that key and is no other
/// key here.
fn shares_its_virtual_key(binding: Binding) -> bool {
    let key = binding.key();
    let own = code(key);
    setting_off(binding)
        .into_iter()
        .any(|other| other != key && code(other) != own)
}

/// The virtual key each installed layout, and this thread's, gives `key`.
fn layouts_give(key: Key) -> Vec<Option<u16>> {
    let mut given: Vec<Option<u16>> = layouts()
        .into_iter()
        .map(|layout| virtual_key_in(key, layout))
        .collect();
    given.push(virtual_key(key));
    given
}

/// Whether the layouts do not agree on a key's virtual key.
fn moves(given: &[Option<u16>]) -> bool {
    given.windows(2).any(|pair| pair[0] != pair[1])
}

/// Each registered id and the combination (modifiers, virtual key) it was
/// registered with: what Windows matches, whatever the layout says now.
type Combinations = Vec<(i32, (u32, u32))>;

/// Registers `binding` as hotkey `id`; the combination Windows took.
#[allow(unsafe_code)]
fn register_one(hwnd: HWND, id: i32, binding: Binding) -> Result<(u32, u32), NotRegistered> {
    if let Some(why) = not_yet(binding) {
        return Err(why);
    }
    let Some((modifiers, vk)) = combination(binding) else {
        return Err(NotRegistered::Failed(
            "its key has no virtual key on this keyboard layout"
                .to_owned()
                .into(),
        ));
    };
    // SAFETY: `hwnd` is this thread's live window; no pointers.
    if unsafe { RegisterHotKey(hwnd, id, modifiers, vk) } != 0 {
        return Ok((modifiers, vk));
    }
    let err = io::Error::last_os_error();
    let taken = i64::from(ERROR_HOTKEY_ALREADY_REGISTERED);
    if err.raw_os_error().map(i64::from) == Some(taken) {
        Err(NotRegistered::Taken)
    } else {
        Err(NotRegistered::Failed(err.to_string().into()))
    }
}

/// What `binding` registers with Windows on this thread's layout: its
/// modifiers and virtual key. Two bindings with one combination (Enter and
/// keypad Enter) are one hotkey to Windows. `None` for a key without a
/// virtual key.
fn combination(binding: Binding) -> Option<(u32, u32)> {
    let vk = registered_key(binding)?;
    let modifiers = binding
        .modifiers()
        .iter()
        .fold(MOD_NOREPEAT, |all, modifier| all | modifier_flag(modifier));
    Some((modifiers, u32::from(vk)))
}

/// The virtual key a keyboard gives `binding`'s key while its modifiers
/// are down, where that is not the key's own: Pause with Ctrl is Break
/// (`VK_CANCEL`), as measured in the WN01 VM, and a hotkey on Ctrl and
/// `VK_PAUSE` never fires from a keyboard.
fn held_as(binding: Binding) -> Option<u16> {
    let ctrl = binding.modifiers().contains(Modifier::Ctrl);
    (ctrl && binding.key().code() == PAUSE).then_some(VK_CANCEL)
}

/// Pause's code.
const PAUSE: u16 = 119;

/// Whether the key state says `key` is down under a virtual key other than
/// `virtual_key` gives it: Pause under Break's while Ctrl is down. A
/// keypad key's number, under NumLock, is the recording's to read.
#[allow(unsafe_code)]
fn down_as_break(key: Key) -> bool {
    // SAFETY: plain call. The high bit says the key is down.
    as_break(key, || unsafe {
        GetAsyncKeyState(i32::from(VK_CANCEL)) < 0
    })
}

/// Whether `key` is down as Break, `break_down` saying whether Break's
/// virtual key is: only Pause is.
fn as_break(key: Key, break_down: impl FnOnce() -> bool) -> bool {
    key.code() == PAUSE && break_down()
}

fn modifier_flag(modifier: Modifier) -> u32 {
    match modifier {
        Modifier::Ctrl => MOD_CONTROL,
        Modifier::Shift => MOD_SHIFT,
        Modifier::Alt => MOD_ALT,
        Modifier::Meta => MOD_WIN,
    }
}

/// The virtual key Windows gives `key` on the layout in use: left and
/// right modifiers apart. `None` for a key without one.
#[allow(unsafe_code)]
fn virtual_key(key: Key) -> Option<u16> {
    virtual_key_in(key, null_mut())
}

/// The virtual key `layout` gives `key`; the thread's own layout when it is
/// null.
#[allow(unsafe_code)]
fn virtual_key_in(key: Key, layout: HKL) -> Option<u16> {
    match code(key)? {
        Code::Virtual(vk) => Some(vk),
        Code::Scan { scan, extended } => {
            let scan = u32::from(scan) | if extended { 0xE000 } else { 0 };
            // SAFETY: plain call; a null layout is the thread's own.
            let vk = unsafe { MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK_EX, layout) };
            u16::try_from(vk).ok().filter(|&vk| vk != 0)
        }
    }
}

/// The keyboard layouts the user has installed, which the window in front
/// may use rather than this thread's.
#[allow(unsafe_code)]
fn layouts() -> Vec<HKL> {
    // SAFETY: a null buffer asks for the count alone.
    let count = unsafe { GetKeyboardLayoutList(0, null_mut()) };
    let mut layouts = vec![null_mut(); usize::try_from(count).unwrap_or(0)];
    // SAFETY: room for `count` handles; Windows writes at most that many.
    let written = unsafe { GetKeyboardLayoutList(count, layouts.as_mut_ptr()) };
    layouts.truncate(usize::try_from(written).unwrap_or(0));
    layouts
}

/// The virtual key `binding` registers on this thread's layout: its key's,
/// or Break's for Pause with Ctrl ([`held_as`]).
fn registered_key(binding: Binding) -> Option<u16> {
    held_as(binding).or_else(|| virtual_key(binding.key()))
}

/// The keys that set off a hotkey on `binding` on this thread's layout,
/// the one it was registered with: what raw input matches a stop against,
/// so a key another layout maps there (Z for a Y) stops nothing Windows
/// would not.
fn set_off_here(binding: Binding) -> Vec<Key> {
    set_off_by(binding.key(), registered_key(binding))
}

/// The keys that set off a hotkey on `key` registered with virtual key
/// `vk`, on this thread's layout ([`set_off_here`]).
fn set_off_by(key: Key, vk: Option<u16>) -> Vec<Key> {
    let Some(vk) = vk else {
        return vec![key];
    };
    let mut keys = vec![key];
    keys.extend(keys::sendable().filter(|&other| other != key && virtual_key(other) == Some(vk)));
    keys
}

/// The keys whose press sets off a hotkey on `binding`: every key the
/// program can send that one of the installed layouts gives the virtual
/// key it was registered with (Enter and keypad Enter; Home and keypad 7,
/// which NumLock decides between; Z for a Y on a German layout), and its
/// key itself whatever it maps to. A layout installed later is not covered
/// until the hotkeys are registered again.
fn setting_off(binding: Binding) -> Vec<Key> {
    setting_off_by(binding.key(), registered_key(binding))
}

/// The keys whose press sets off a hotkey on `key` registered with virtual
/// key `vk`, on any installed layout ([`setting_off`]).
fn setting_off_by(key: Key, vk: Option<u16>) -> Vec<Key> {
    let Some(vk) = vk else {
        return vec![key];
    };
    let layouts = layouts();
    let mut keys = vec![key];
    keys.extend(keys::sendable().filter(|&other| {
        other != key
            && (virtual_key(other) == Some(vk)
                || layouts
                    .iter()
                    .any(|&layout| virtual_key_in(other, layout) == Some(vk)))
    }));
    keys
}

/// Raw keyboard input for this thread's window, and the user's key state:
/// a key the program holds (in the watchdog's table) is never read as the
/// user's. Its marked release still reaches core, but only to take back
/// what the key state said of it.
struct RawKeyboard<'a> {
    window: HWND,
    own: &'a Table,
}

impl<'a> RawKeyboard<'a> {
    fn new(window: HWND, own: &'a Table) -> RawKeyboard<'a> {
        RawKeyboard { window, own }
    }
}

impl Keyboard for RawKeyboard<'_> {
    /// Reads every keyboard, whatever window is in front, unless a
    /// recording reads them already.
    fn start(&mut self) -> io::Result<()> {
        raw_input::claim(Holder::Hotkeys, self.window).inspect_err(|err| {
            log::line(format_args!(
                "auto-clicker: the keyboard could not be read for the hotkeys: {err}"
            ));
        })
    }

    /// Stops reading them, unless a recording still does.
    fn stop(&mut self) {
        raw_input::release(Holder::Hotkeys);
    }

    #[allow(unsafe_code)]
    fn held(&self, code: u16) -> bool {
        let Some(key) = Key::new(code) else {
            return false;
        };
        let Some(vk) = virtual_key(key) else {
            return false;
        };
        // SAFETY: plain call. The high bit says the key is down.
        let down = unsafe { GetAsyncKeyState(i32::from(vk)) < 0 } || down_as_break(key);
        // Asked after the state: the program marks a key before it presses
        // it. A release it sent that the state does not show yet is caught
        // by its marked event coming up.
        down && !self.own.owes(Held::Key(key))
    }
}

#[cfg(test)]
mod tests;
