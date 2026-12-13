//! Raw input on the message thread (#142): the one owner of its
//! registration, and the one reading of each `WM_INPUT`.
//!
//! The keyboard is registered while the hotkeys or a recording read it, the
//! mouse only while a recording runs, so the hotkeys letting go never
//! removes a recording's keyboard, and the reverse; with neither, nothing
//! is registered (invariant N5). Both are read with `RIDEV_INPUTSINK`,
//! whatever window is in front (X03).
//!
//! Each event is read once into a [`Raw`], which the hotkeys and the
//! recording then take in turn. What carries the program's marker in the
//! low 32 bits of its extra information is the program's own (decision 8),
//! and says so.

use std::cell::Cell;
use std::io;
use std::ptr::null_mut;

use auto_clicker_core::log;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_INSERT, VK_LEFT,
    VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1, RI_MOUSE_BUTTON_4_UP, RI_MOUSE_BUTTON_5_UP,
    RI_MOUSE_LEFT_BUTTON_UP, RI_MOUSE_MIDDLE_BUTTON_UP, RI_MOUSE_RIGHT_BUTTON_UP,
};

use crate::output::{MARKER, received_key};

/// The generic desktop page's keyboard usage.
const KEYBOARD: (u16, u16) = (1, 6);

/// The generic desktop page's mouse usage.
const MOUSE: (u16, u16) = (1, 2);

/// The virtual key raw input gives a key the layout has none for: the IME
/// keys, Yen, Power and Wake (measured in the WN01 VM, build 26300.9974),
/// and a fake prefix (the `E0 2A` around an extended key, Pause's `E1 1D
/// 45`).
const NO_KEY: u16 = 0xFF;

/// The scan code the key table takes for NumLock whatever its flags, and
/// the second half of Pause's prefix.
const NUMLOCK_SCAN: u16 = 0x45;

/// Who reads raw input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    /// The hotkeys, for the keyboard alone.
    Hotkeys,
    /// A recording, for the keyboard and the mouse.
    Recording,
}

/// Who holds a share of raw input now.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Shares {
    hotkeys: bool,
    recording: bool,
}

impl Shares {
    /// The same, with `holder`'s share `held`.
    fn with(self, holder: Holder, held: bool) -> Shares {
        match holder {
            Holder::Hotkeys => Shares {
                hotkeys: held,
                ..self
            },
            Holder::Recording => Shares {
                recording: held,
                ..self
            },
        }
    }

    /// What they read: the keyboard for either, the mouse for a recording.
    fn devices(self) -> Devices {
        Devices {
            keyboard: self.hotkeys || self.recording,
            mouse: self.recording,
        }
    }
}

/// Which devices are registered, or wanted so.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Devices {
    keyboard: bool,
    mouse: bool,
}

impl Devices {
    fn has(self, device: Device) -> bool {
        match device {
            Device::Keyboard => self.keyboard,
            Device::Mouse => self.mouse,
        }
    }

    /// Whether every device `wanted` has is here.
    fn covers(self, wanted: Devices) -> bool {
        (self.keyboard || !wanted.keyboard) && (self.mouse || !wanted.mouse)
    }

    fn set(&mut self, device: Device, on: bool) {
        match device {
            Device::Keyboard => self.keyboard = on,
            Device::Mouse => self.mouse = on,
        }
    }
}

/// A device raw input reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Device {
    Keyboard,
    Mouse,
}

impl Device {
    fn usage(self) -> (u16, u16) {
        match self {
            Device::Keyboard => KEYBOARD,
            Device::Mouse => MOUSE,
        }
    }
}

thread_local! {
    static SHARES: Cell<Shares> = Cell::default();
    /// What Windows has registered, as far as its answers said: a removal
    /// it refused stays here, and is tried again.
    static REGISTERED: Cell<Devices> = Cell::default();
    /// The window raw input goes to.
    static WINDOW: Cell<HWND> = const { Cell::new(null_mut()) };
    /// Whether the last removal tried failed, so a failure that lasts is
    /// logged once.
    static FAILING: Cell<bool> = const { Cell::new(false) };
}

/// `holder` reads raw input from now on, sent to `window`: what it needs
/// and no one read yet is registered. A claim Windows refused is not
/// counted, and what it registered is removed again; a removal Windows
/// refuses then is tried again at each raw event ([`settle`]).
///
/// # Errors
/// Windows refused a registration.
pub(crate) fn claim(holder: Holder, window: HWND) -> io::Result<()> {
    WINDOW.set(window);
    claim_by(holder, &mut windows)
}

/// `holder` reads no more raw input: what no one reads any more is removed.
/// A removal Windows refuses is tried again at the next raw event
/// ([`settle`]).
pub(crate) fn release(holder: Holder) {
    release_by(holder, &mut windows);
}

/// Tries again what Windows refused to remove: called at each raw event,
/// which a registration nobody wants still brings.
pub(crate) fn settle() {
    settle_by(&mut windows);
}

/// Registers (`true`) or removes a device with Windows, for this thread's
/// window.
type Change<'a> = &'a mut dyn FnMut(Device, bool) -> io::Result<()>;

/// Asks Windows: registers `device` for this thread's window, or removes it.
fn windows(device: Device, on: bool) -> io::Result<()> {
    match on {
        true => register(
            device.usage(),
            RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
            WINDOW.get(),
        ),
        false => register(device.usage(), RIDEV_REMOVE, null_mut()),
    }
}

/// A claim stands once what it reads is registered, whatever an old
/// removal still owed says.
fn claim_by(holder: Holder, change: Change<'_>) -> io::Result<()> {
    let before = SHARES.get();
    let wanted = before.with(holder, true);
    if let Err(err) = sync(wanted.devices(), change)
        && !REGISTERED.get().covers(wanted.devices())
    {
        // What it registered goes again.
        let _ = sync(before.devices(), change);
        return Err(err);
    }
    SHARES.set(wanted);
    Ok(())
}

fn release_by(holder: Holder, change: Change<'_>) {
    let left = SHARES.get().with(holder, false);
    SHARES.set(left);
    let _ = sync(left.devices(), change);
}

fn settle_by(change: Change<'_>) {
    let wanted = SHARES.get().devices();
    if REGISTERED.get() != wanted {
        let _ = sync(wanted, change);
    }
}

/// Registers and removes what it takes for `wanted` to be what is
/// registered, recording what was done. A removal refused is logged once
/// while it keeps failing.
fn sync(wanted: Devices, change: Change<'_>) -> io::Result<()> {
    let (registered, result) = reconcile(REGISTERED.get(), wanted, change);
    REGISTERED.set(registered);
    let removal_failed =
        registered.keyboard && !wanted.keyboard || registered.mouse && !wanted.mouse;
    if removal_failed && !FAILING.replace(true) {
        log::line(format_args!(
            "auto-clicker: a raw input registration could not be removed; it is tried again at each event"
        ));
    }
    if !removal_failed {
        FAILING.set(false);
    }
    result
}

/// What is registered after asking `change` to register (`true`) or
/// remove (`false`) each device that `registered` has otherwise than
/// `wanted`, and the first refusal. A device stays as it was where
/// `change` failed.
fn reconcile(
    registered: Devices,
    wanted: Devices,
    change: Change<'_>,
) -> (Devices, io::Result<()>) {
    let mut now = registered;
    let mut refused = None;
    for device in [Device::Keyboard, Device::Mouse] {
        let want = wanted.has(device);
        if now.has(device) == want {
            continue;
        }
        match change(device, want) {
            Ok(()) => now.set(device, want),
            Err(err) => refused = refused.or(Some(err)),
        }
    }
    (now, refused.map_or(Ok(()), Err))
}

#[allow(unsafe_code)]
fn register(usage: (u16, u16), flags: u32, target: HWND) -> io::Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: usage.0,
        usUsage: usage.1,
        dwFlags: flags,
        hwndTarget: target,
    };
    let size = u32::try_from(size_of::<RAWINPUTDEVICE>()).unwrap_or(u32::MAX);
    // SAFETY: one device, fully set, alive for the call.
    if unsafe { RegisterRawInputDevices(&device, 1, size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// One raw input event, read once.
pub(crate) enum Raw {
    Key(RawKey),
    Mouse(RawMouse),
}

/// A key of the program's table went down or came up.
pub(crate) struct RawKey {
    pub(crate) code: u16,
    pub(crate) down: bool,
    /// The program sent it.
    pub(crate) marked: bool,
}

/// What a mouse did in one event.
pub(crate) struct RawMouse {
    /// The `RI_MOUSE_*` transitions of its buttons and wheel.
    pub(crate) buttons: u16,
    /// The wheel's turn, in 120ths of a notch, when `buttons` says it
    /// turned.
    pub(crate) wheel: i16,
    /// Relative motion; `None` for an absolute move (a tablet, a remote
    /// desktop), which reports where the pointer went, not how far.
    pub(crate) motion: Option<(i32, i32)>,
    /// The program sent it.
    pub(crate) marked: bool,
}

impl Raw {
    /// Whether the program sent it.
    pub(crate) fn marked(&self) -> bool {
        match self {
            Raw::Key(key) => key.marked,
            Raw::Mouse(mouse) => mouse.marked,
        }
    }
}

/// A `WM_INPUT` whose event Windows would not hand over: what it said is
/// lost, so whatever was held may have changed unheard.
pub(crate) struct Unread;

impl RawMouse {
    /// Whether it lets go of a button.
    pub(crate) fn lets_go(&self) -> bool {
        const UPS: u32 = RI_MOUSE_LEFT_BUTTON_UP
            | RI_MOUSE_RIGHT_BUTTON_UP
            | RI_MOUSE_MIDDLE_BUTTON_UP
            | RI_MOUSE_BUTTON_4_UP
            | RI_MOUSE_BUTTON_5_UP;
        u32::from(self.buttons) & UPS != 0
    }
}

/// The event a `WM_INPUT` carries; `None` for a key the program does not
/// know, a fake prefix, or another kind of device.
///
/// # Errors
/// The event could not be read.
#[allow(unsafe_code)]
pub(crate) fn read(lparam: LPARAM) -> Result<Option<Raw>, Unread> {
    let mut input = RAWINPUT::default();
    let mut size = u32::try_from(size_of::<RAWINPUT>()).map_err(|_| Unread)?;
    let header = u32::try_from(size_of::<RAWINPUTHEADER>()).map_err(|_| Unread)?;
    // SAFETY: `lparam` is the handle the message carries; `input` is
    // `size` writable bytes, room for any keyboard or mouse event.
    let read = unsafe {
        GetRawInputData(
            lparam as HRAWINPUT,
            RID_INPUT,
            (&raw mut input).cast(),
            &mut size,
            header,
        )
    };
    if read == u32::MAX || read == 0 {
        return Err(Unread);
    }
    Ok(match input.header.dwType {
        // SAFETY: a keyboard event, so the union holds its keyboard part.
        RIM_TYPEKEYBOARD if overrun(unsafe { input.data.keyboard }) => return Err(Unread),
        // SAFETY: a keyboard event, so the union holds its keyboard part.
        RIM_TYPEKEYBOARD => key(unsafe { input.data.keyboard }).map(Raw::Key),
        // SAFETY: a mouse event, so the union holds its mouse part.
        RIM_TYPEMOUSE => Some(Raw::Mouse(mouse(unsafe { input.data.mouse }))),
        _ => None,
    })
}

fn key(keyboard: windows_sys::Win32::UI::Input::RAWKEYBOARD) -> Option<RawKey> {
    let flags = u32::from(keyboard.Flags);
    // A prefix would read as NumLock (`45`) or Ctrl (`E1 1D`): no key went
    // down. Another key without a virtual key is read by its scan code.
    let prefix = keyboard.MakeCode == NUMLOCK_SCAN || flags & RI_KEY_E1 != 0;
    if keyboard.VKey == NO_KEY && prefix {
        return None;
    }
    let (scan, extended) = scan_code(keyboard.MakeCode, flags, keyboard.VKey)?;
    Some(RawKey {
        code: received_key(scan, extended, keyboard.VKey)?.code(),
        down: flags & RI_KEY_BREAK == 0,
        marked: keyboard.ExtraInformation == MARKER,
    })
}

#[allow(unsafe_code)]
fn mouse(mouse: windows_sys::Win32::UI::Input::RAWMOUSE) -> RawMouse {
    // SAFETY: both halves of the union are plain integers; the flags and
    // data are the halves Windows fills in.
    let buttons = unsafe { mouse.Anonymous.Anonymous };
    let absolute = mouse.usFlags & MOUSE_MOVE_ABSOLUTE != 0;
    RawMouse {
        buttons: buttons.usButtonFlags,
        // The turn is signed: away from the user is positive.
        wheel: i16::from_ne_bytes(buttons.usButtonData.to_ne_bytes()),
        motion: (!absolute).then_some((mouse.lLastX, mouse.lLastY)),
        // The low 32 bits are all a raw event keeps of what was sent.
        marked: mouse.ulExtraInformation == MARKER,
    }
}

/// The scan code a keyboard reports when it lost key events
/// (`KEYBOARD_OVERRUN_MAKE_CODE`).
const OVERRUN: u16 = 0xff;

/// Whether `keyboard` says the keyboard lost key events: what was held may
/// have changed unheard, as for an event Windows would not hand over.
fn overrun(keyboard: windows_sys::Win32::UI::Input::RAWKEYBOARD) -> bool {
    keyboard.MakeCode == OVERRUN
}

/// The virtual keys of the keys between the main keys and the keypad,
/// which the keypad's keys share with NumLock off.
const NAVIGATION: [u16; 10] = [
    VK_INSERT, VK_DELETE, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN,
];

/// The set-1 scan code of a raw keyboard event, and whether it is an `E0`
/// key. Another program may send a key by its virtual key alone: raw input
/// then reports no scan code (measured in the WN01 VM, build 26300.9974),
/// and the layout's scan code for that virtual key stands in. The layout
/// gives a navigation key the keypad's code, without `E0` (Right as 0x4D,
/// keypad 6), so a navigation key, or one sent with the extended flag, is
/// the `E0` key: what was sent as `VK_RIGHT` is Right.
#[allow(unsafe_code)]
fn scan_code(made: u16, flags: u32, vk: u16) -> Option<(u8, bool)> {
    let sent_extended = flags & RI_KEY_E0 != 0;
    if made != 0 {
        return Some((u8::try_from(made).ok()?, sent_extended));
    }
    // SAFETY: plain call.
    let mapped = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) };
    let extended = mapped & 0xff00 == 0xe000 || sent_extended || NAVIGATION.contains(&vk);
    Some((u8::try_from(mapped & 0xff).ok()?, extended)).filter(|&(scan, _)| scan != 0)
}

#[cfg(test)]
mod tests;
