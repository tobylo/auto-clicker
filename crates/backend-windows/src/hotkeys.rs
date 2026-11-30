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
use std::sync::{Arc, PoisonError};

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
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayoutList, HKL, MAPVK_VSC_TO_VK_EX, MOD_ALT, MOD_CONTROL,
    MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, MapVirtualKeyExW, RegisterHotKey, UnregisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, EVENT_SYSTEM_DESKTOPSWITCH, GIDC_REMOVAL, MSG, PM_REMOVE, PeekMessageW,
    PostQuitMessage, WINEVENT_OUTOFCONTEXT, WM_APP, WM_HOTKEY, WM_INPUT, WM_INPUT_DEVICE_CHANGE,
    WM_QUIT,
};

use crate::message_thread::Remote;
use crate::output::keys::{self, Code, code};
use crate::raw_input::{self, Holder, Raw, RawKey, Unread};
use crate::watchdog::Table;

mod recording;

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
        self.wanted(|wanted| {
            wanted.reader = Some(Wish {
                id,
                bindings,
                own,
                send,
                watching: Watching::default(),
                recording: None,
            });
        });
        let reading = HotkeyReading {
            remote: self.clone(),
            id,
        };
        self.post(WM_HOTKEYS_CHANGED, 0, 0)?;
        Ok(reading)
    }

    fn wanted(&self, change: impl FnOnce(&mut Wanted)) {
        change(
            &mut self
                .hotkeys()
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

impl HotkeyReading {
    /// The controller now wants the keyboard read for `watching`.
    ///
    /// # Errors
    /// The window is gone, or Windows refused the post; the next post
    /// brings the thread up to date.
    pub fn watch(&self, watching: Watching) -> io::Result<()> {
        self.remote.wanted(|wanted| {
            if let Some(wish) = wanted.reader.as_mut().filter(|wish| wish.id == self.id) {
                wish.watching = watching;
            }
        });
        self.remote.post(WM_HOTKEYS_CHANGED, 0, 0)
    }

    /// The recording with this id runs now, and what raw input says goes
    /// to `sink`; or, with `None`, no recording runs.
    ///
    /// # Errors
    /// The window is gone, or Windows refused the post. A recording asked
    /// for then never starts reading; one that ended stops reading at the
    /// next raw event, which checks.
    pub fn record(&self, recording: Option<(u64, RecordSink)>) -> io::Result<()> {
        self.remote.wanted(|wanted| {
            if let Some(wish) = wanted.reader.as_mut().filter(|wish| wish.id == self.id) {
                wish.recording = recording;
            }
        });
        self.remote.post(WM_HOTKEYS_CHANGED, 0, 0)
    }
}

impl Drop for HotkeyReading {
    /// Unregisters the hotkeys, unless another reader took over already.
    fn drop(&mut self) {
        self.remote.wanted(|wanted| {
            if wanted
                .reader
                .as_ref()
                .is_some_and(|wish| wish.id == self.id)
            {
                wanted.reader = None;
            }
        });
        // A window that is gone took the hotkeys with it; a full queue is
        // caught up by the next post, or by the window's end.
        let _ = self.remote.post(WM_HOTKEYS_CHANGED, 0, 0);
    }
}

/// The hotkeys registered on this thread, for one reader.
struct Active {
    id: u64,
    own: Arc<Table>,
    send: Sink,
    /// The hotkey id Windows reports and the action, for each one it took.
    ids: Vec<(i32, Action)>,
    watching: Watching,
    registered: Registered,
    bindings: Bindings,
    /// The recording read for, while one runs.
    recording: Option<Recording>,
}

/// What a step on the active hotkeys says, in order.
enum Said {
    Hotkey(HotkeyEvent),
    Heard(Heard),
}

/// What the thread sends, with where it goes.
enum Sent {
    Hotkey(Sink, HotkeyEvent),
    Heard(RecordSink, u64, Heard),
}

impl Sent {
    /// The press that fired a hotkey, if this is one.
    fn firing(&self) -> Option<Action> {
        match self {
            Sent::Heard(_, _, Heard::Key(input)) if input.pressed => input.fired,
            _ => None,
        }
    }

    /// The key it presses (`true`) or releases (`false`), if it is a key
    /// heard that fired nothing.
    fn key(&self) -> Option<(u16, bool)> {
        match self {
            Sent::Heard(_, _, Heard::Key(input)) if input.fired.is_none() => {
                Some((input.code, input.pressed))
            }
            _ => None,
        }
    }
}

/// Sends what the thread says, in order.
fn deliver(sent: Vec<Sent>) {
    for sent in sent {
        match sent {
            Sent::Hotkey(send, event) => send(event),
            Sent::Heard(sink, id, heard) => sink(id, Recorded::Heard(heard)),
        }
    }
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
    let wish = remote
        .hotkeys()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .reader
        .clone();
    let current = ACTIVE.with_borrow(|active| active.as_ref().map(|active| active.id));
    if current != wish.as_ref().map(|wish| wish.id) {
        end(hwnd);
        if let Some(wish) = &wish {
            ACTIVE.set(Some(register(hwnd, wish)));
            watch_desktop(hwnd);
        }
    }
    let (watching, recording) = wish
        .map(|wish| (wish.watching, wish.recording))
        .unwrap_or_default();
    with_active(hwnd, |active, keyboard| {
        let mut said = record(hwnd, active, recording);
        if active.watching != watching {
            active.watching = watching.clone();
            said.extend(hotkeys(active.registered.watch(watching, keyboard)));
        }
        said
    })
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
    match active.recording {
        Some(_) => vec![Said::Heard(Recording::held(&active.own))],
        None => Vec::new(),
    }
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
        .map(|wish| (wish.id, wish.recording.as_ref().map(|&(id, _)| id)));
    let reader_gone = ACTIVE.with_borrow_mut(|active| {
        let Some(active) = active.as_mut() else {
            return false;
        };
        if wanted.map(|(id, _)| id) != Some(active.id) {
            return true;
        }
        let recording = wanted.and_then(|(_, recording)| recording);
        if active.recording.as_ref().map(|recording| recording.id) != recording {
            active.recording = None;
        }
        false
    });
    if reader_gone {
        end(hwnd);
    }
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
    for &(id, _) in &active.ids {
        // SAFETY: `hwnd` is this thread's window, which registered `id`.
        // A failure leaves a hotkey that goes with the window.
        #[allow(unsafe_code)]
        unsafe {
            UnregisterHotKey(hwnd, id)
        };
    }
}

/// The session was locked, unlocked or switched, the input desktop
/// switched, the system slept or woke, or a keyboard or mouse went away:
/// the keys followed are forgotten (core's [`Registered::session_changed`]),
/// and a recording reads what the user holds again.
pub(crate) fn session_changed(hwnd: HWND) {
    deliver(with_active(hwnd, |active, keyboard| {
        let mut said = Vec::new();
        if active.recording.is_some() {
            said.push(Said::Heard(Recording::held(&active.own)));
        }
        said.extend(hotkeys(active.registered.session_changed(keyboard)));
        said
    }));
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
fn hotkey(hwnd: HWND, id: WPARAM) {
    let mut sent = drain_input(hwnd);
    let mut fired = with_active(hwnd, |active, keyboard| {
        let action = active
            .ids
            .iter()
            .find(|&&(registered, _)| usize::try_from(registered).ok() == Some(id))
            .map(|&(_, action)| action);
        match action {
            Some(action) => {
                let events = active.registered.hotkey(action, keyboard);
                active.fired(events, None)
            }
            None => Vec::new(),
        }
    });
    let bindings = ACTIVE.with_borrow(|active| active.as_ref().map(|active| active.bindings));
    if let (Some(at), Some(bindings)) = (
        fired.iter().position(|one| one.firing().is_some()),
        bindings,
    ) {
        let press = fired.remove(at);
        if let Some(action) = press.firing() {
            place(&mut sent, press, bindings.binding(action));
        }
    }
    sent.extend(fired);
    deliver(sent);
}

/// Puts `press`, the press that fired `binding`, where in `sent` it went
/// down: where all of its modifiers had come down last before its key came
/// up (the first release of its key that has such a point before it), or,
/// with no such release, where they last came down. Windows never shows
/// the press itself in raw input, so a raw press of its key between there
/// and the release is that key repeating while the thread was busy: the
/// first one gives way to it. With its modifiers never all down, it goes
/// last.
fn place(sent: &mut Vec<Sent>, press: Sent, binding: Binding) {
    let keys: Vec<Option<(u16, bool)>> = sent.iter().map(Sent::key).collect();
    let key = binding.key().code();
    let starts = chord_starts(&keys, binding);
    let chosen = (0..keys.len())
        .filter(|&at| keys[at] == Some((key, false)))
        .find_map(|release| {
            let from = starts.iter().rev().find(|&&start| start <= release)?;
            Some((*from, release))
        })
        .or_else(|| starts.last().map(|&from| (from, keys.len())));
    let Some((from, until)) = chosen else {
        sent.push(press);
        return;
    };
    match (from..until).find(|&at| keys[at] == Some((key, true))) {
        Some(repeat) => sent[repeat] = press,
        None => sent.insert(from, press),
    }
}

/// `down` after a key's press (`true`) or release.
fn after_move(down: &mut Vec<u16>, (code, pressed): (u16, bool)) {
    down.retain(|&held| held != code);
    if pressed {
        down.push(code);
    }
}

/// The places in `keys` (before the event at each) where every modifier
/// of `binding` came to be down together. A modifier none of whose keys
/// moves was down throughout, as it was when the hotkey fired; a key
/// whose first move is a release was down at the start. One pass.
fn chord_starts(keys: &[Option<(u16, bool)>], binding: Binding) -> Vec<usize> {
    let first = first_moves(keys);
    let modifiers: Vec<[u16; 2]> = binding
        .modifiers()
        .iter()
        .map(|m| m.codes())
        .filter(|codes| {
            codes
                .iter()
                .any(|code| first.iter().any(|&(seen, _)| seen == *code))
        })
        .collect();
    let is_modifier = |code: u16| modifiers.iter().flatten().any(|&m| m == code);
    let mut down: Vec<u16> = first
        .iter()
        .filter(|&&(code, pressed)| !pressed && is_modifier(code))
        .map(|&(code, _)| code)
        .collect();
    let all_down = |down: &[u16]| {
        modifiers
            .iter()
            .all(|codes| codes.iter().any(|code| down.contains(code)))
    };
    let mut starts = Vec::new();
    let mut was = false;
    for at in 0..=keys.len() {
        let now = all_down(&down);
        if now && !was {
            starts.push(at);
        }
        was = now;
        let moved = keys.get(at).copied().flatten();
        if let Some(moved) = moved.filter(|&(code, _)| is_modifier(code)) {
            after_move(&mut down, moved);
        }
    }
    starts
}

/// Each key's first move in `keys`, in order.
fn first_moves(keys: &[Option<(u16, bool)>]) -> Vec<(u16, bool)> {
    let mut first: Vec<(u16, bool)> = Vec::new();
    for &(code, pressed) in keys.iter().flatten() {
        if !first.iter().any(|&(seen, _)| seen == code) {
            first.push((code, pressed));
        }
    }
    first
}

/// A `WM_INPUT`; the window procedure leaves it to `DefWindowProc` after.
fn input(hwnd: HWND, lparam: LPARAM) {
    deliver(heard(hwnd, lparam));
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
        Err(Unread) => return with_active(hwnd, |active, _| reread(active)),
    };
    with_active(hwnd, |active, keyboard| match raw {
        Raw::Key(key) => key_input(active, &key, keyboard),
        Raw::Mouse(mouse) => match &mut active.recording {
            // The program's own is never heard (decision 8), but its
            // button let go has what is held read again, as for a key.
            Some(_) if mouse.marked && mouse.lets_go() => reread(active),
            Some(recording) if !mouse.marked => recording
                .mouse(&mouse)
                .into_iter()
                .map(Said::Heard)
                .collect(),
            _ => Vec::new(),
        },
    })
}

/// What the user holds, read again for the recording, if one runs.
fn reread(active: &Active) -> Vec<Said> {
    match active.recording {
        Some(_) => vec![Said::Heard(Recording::held(&active.own))],
        None => Vec::new(),
    }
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
        let mut said = reread(active);
        said.extend(hotkeys(active.registered.own_release(code, keyboard)));
        return said;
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

/// Handles every `WM_INPUT` waiting in the queue, in order. Each takes
/// microseconds, so no keyboard outruns the loop; only a program flooding
/// the input stream faster could, which holds up the whole desktop as
/// well. A `WM_QUIT`, which `PeekMessage` takes whatever the filter, is
/// posted again for the thread's loop, which ends on it. What they say
/// is the caller's to send.
#[allow(unsafe_code)]
fn drain_input(hwnd: HWND) -> Vec<Sent> {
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
        sent.extend(heard(hwnd, message.lParam));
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
                    Some(Sent::Heard(Arc::clone(sink), *id, heard))
                }
            })
            .collect()
    })
}

/// Registers each of `wish`'s bindings, and tells its reader the triggers
/// and which Windows refused.
fn register(hwnd: HWND, wish: &Wish) -> Active {
    let mut ids = Vec::new();
    let mut taken = Vec::new();
    let mut refused = Vec::new();
    for (index, (action, binding)) in wish.bindings.actions().into_iter().enumerate() {
        let id = hotkey_id(wish.id, index);
        match register_one(hwnd, id, binding) {
            Ok(()) => {
                ids.push((id, action));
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
    let triggers = Triggers::bound(&wish.bindings, |binding| setting_off(binding.key()));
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
        watching: Watching::default(),
        registered: Registered::new(taken, |binding| set_off_here(binding.key())),
        bindings: wish.bindings,
        recording: None,
    }
}

/// The hotkey ids a program may use run from 0 to 0xBFFF.
const HOTKEY_IDS: u64 = 0xC000;

/// The id of a reader's `index`th hotkey: each reader its own three, so a
/// `WM_HOTKEY` still queued from a reader that was replaced matches none of
/// its replacement's (they come round again only after 16,383 readers).
fn hotkey_id(reader: u64, index: usize) -> i32 {
    let block = reader % (HOTKEY_IDS / 3 - 1);
    let index = u64::try_from(index).unwrap_or(0) % 3;
    // Below 0xC000, so it fits.
    i32::try_from(block * 3 + index + 1).unwrap_or(1)
}

/// Keys Windows reports in raw input otherwise than they are sent, which
/// WN09c measures before reading them back: SysRq (Alt+PrintScreen comes as
/// plain 0x54), Pause (Ctrl+Pause comes as Break), Hangeul and Hanja. A
/// hotkey on one could not be stopped behind a game that turns hotkeys
/// off, so it is not registered yet.
const READ_BACK_LATER: [u16; 4] = [99, 119, 122, 123];

/// Why `binding` is not registered yet, if it is not.
fn not_yet(binding: Binding) -> Option<NotRegistered> {
    let why = if READ_BACK_LATER.contains(&binding.key().code()) {
        "its key cannot be read back on Windows yet"
    } else if moves(&layouts_give(binding.key())) {
        // Raw input would match its stop on this thread's layout alone, and
        // a game with another layout in front turns the hotkey off (WN10
        // matches across layouts).
        "its key is another key on one of your keyboard layouts"
    } else {
        return None;
    };
    Some(NotRegistered::Failed(why.to_owned().into()))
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

#[allow(unsafe_code)]
fn register_one(hwnd: HWND, id: i32, binding: Binding) -> Result<(), NotRegistered> {
    if let Some(why) = not_yet(binding) {
        return Err(why);
    }
    let Some(vk) = virtual_key(binding.key()) else {
        return Err(NotRegistered::Failed(
            "its key has no virtual key on this keyboard layout"
                .to_owned()
                .into(),
        ));
    };
    let modifiers = binding
        .modifiers()
        .iter()
        .fold(MOD_NOREPEAT, |all, modifier| all | modifier_flag(modifier));
    // SAFETY: `hwnd` is this thread's live window; no pointers.
    if unsafe { RegisterHotKey(hwnd, id, modifiers, u32::from(vk)) } != 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    let taken = i64::from(ERROR_HOTKEY_ALREADY_REGISTERED);
    if err.raw_os_error().map(i64::from) == Some(taken) {
        Err(NotRegistered::Taken)
    } else {
        Err(NotRegistered::Failed(err.to_string().into()))
    }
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

/// The keys whose press sets off a hotkey on `key`: every key the program
/// can send that one of the installed layouts gives the virtual key it was
/// registered with (Enter and keypad Enter; Home and keypad 7, which
/// NumLock decides between; Z for a Y on a German layout), and `key`
/// itself whatever it maps to. A layout installed later is not covered
/// until the hotkeys are registered again.
/// The keys that set off a hotkey on `key` on this thread's layout, the one
/// it was registered with: what raw input matches a stop against, so a key
/// another layout maps there (Z for a Y) stops nothing Windows would not.
fn set_off_here(key: Key) -> Vec<Key> {
    let Some(vk) = virtual_key(key) else {
        return vec![key];
    };
    let mut keys = vec![key];
    keys.extend(keys::sendable().filter(|&other| other != key && virtual_key(other) == Some(vk)));
    keys
}

fn setting_off(key: Key) -> Vec<Key> {
    let Some(vk) = virtual_key(key) else {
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
        let down = unsafe { GetAsyncKeyState(i32::from(vk)) < 0 };
        // Asked after the state: the program marks a key before it presses
        // it. A release it sent that the state does not show yet is caught
        // by its marked event coming up.
        down && !self.own.owes(Held::Key(key))
    }
}

#[cfg(test)]
mod tests;
