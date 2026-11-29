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
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC_EX, MapVirtualKeyW};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1};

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
#[derive(Clone, Copy, Default)]
struct Shares {
    hotkeys: bool,
    recording: bool,
}

thread_local! {
    static SHARES: Cell<Shares> = const {
        Cell::new(Shares {
            hotkeys: false,
            recording: false,
        })
    };
}

/// `holder` reads raw input from now on, sent to `window`: what it needs
/// and no one read yet is registered. A claim Windows refused leaves
/// nothing registered that was not before, and is not counted.
///
/// # Errors
/// Windows refused a registration.
pub(crate) fn claim(holder: Holder, window: HWND) -> io::Result<()> {
    let shares = SHARES.get();
    let keyboard_before = shares.hotkeys || shares.recording;
    if !keyboard_before {
        register(KEYBOARD, RIDEV_INPUTSINK | RIDEV_DEVNOTIFY, window)?;
    }
    if holder == Holder::Recording && !shares.recording {
        let mouse = register(MOUSE, RIDEV_INPUTSINK | RIDEV_DEVNOTIFY, window);
        if let Err(err) = mouse {
            if !keyboard_before {
                remove(KEYBOARD);
            }
            return Err(err);
        }
    }
    SHARES.set(match holder {
        Holder::Hotkeys => Shares {
            hotkeys: true,
            ..shares
        },
        Holder::Recording => Shares {
            recording: true,
            ..shares
        },
    });
    Ok(())
}

/// `holder` reads no more raw input: what no one reads any more is removed.
pub(crate) fn release(holder: Holder) {
    let shares = SHARES.get();
    let left = match holder {
        Holder::Hotkeys if shares.hotkeys => Shares {
            hotkeys: false,
            ..shares
        },
        Holder::Recording if shares.recording => {
            remove(MOUSE);
            Shares {
                recording: false,
                ..shares
            }
        }
        _ => return,
    };
    if !left.hotkeys && !left.recording {
        remove(KEYBOARD);
    }
    SHARES.set(left);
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

fn remove(usage: (u16, u16)) {
    if let Err(err) = register(usage, RIDEV_REMOVE, null_mut()) {
        log::line(format_args!(
            "auto-clicker: a raw input registration could not be removed: {err}"
        ));
    }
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

/// The event a `WM_INPUT` carries; `None` when it cannot be read, or for a
/// key the program does not know, or a fake prefix.
#[allow(unsafe_code)]
pub(crate) fn read(lparam: LPARAM) -> Option<Raw> {
    let mut input = RAWINPUT::default();
    let mut size = u32::try_from(size_of::<RAWINPUT>()).ok()?;
    let header = u32::try_from(size_of::<RAWINPUTHEADER>()).ok()?;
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
        return None;
    }
    match input.header.dwType {
        // SAFETY: a keyboard event, so the union holds its keyboard part.
        RIM_TYPEKEYBOARD => key(unsafe { input.data.keyboard }).map(Raw::Key),
        // SAFETY: a mouse event, so the union holds its mouse part.
        RIM_TYPEMOUSE => Some(Raw::Mouse(mouse(unsafe { input.data.mouse }))),
        _ => None,
    }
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

/// The set-1 scan code of a raw keyboard event, and whether it is an `E0`
/// key. Another program may send a key by its virtual key alone, with no
/// scan code: the layout's scan code for that virtual key stands in.
#[allow(unsafe_code)]
fn scan_code(made: u16, flags: u32, vk: u16) -> Option<(u8, bool)> {
    if made != 0 {
        return Some((u8::try_from(made).ok()?, flags & RI_KEY_E0 != 0));
    }
    // SAFETY: plain call.
    let mapped = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) };
    let extended = mapped & 0xff00 == 0xe000;
    Some((u8::try_from(mapped & 0xff).ok()?, extended)).filter(|&(scan, _)| scan != 0)
}

#[cfg(test)]
mod tests;
