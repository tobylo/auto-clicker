use windows_sys::Win32::UI::Input::{RAWKEYBOARD, RAWMOUSE, RAWMOUSE_0, RAWMOUSE_0_0};
use windows_sys::Win32::UI::WindowsAndMessaging::RI_MOUSE_WHEEL;

use super::*;

fn raw_mouse(flags: u16, buttons: u32, data: u16, extra: u32) -> RAWMOUSE {
    RAWMOUSE {
        usFlags: flags,
        Anonymous: RAWMOUSE_0 {
            Anonymous: RAWMOUSE_0_0 {
                usButtonFlags: u16::try_from(buttons).unwrap(),
                usButtonData: data,
            },
        },
        lLastX: 4,
        lLastY: -3,
        ulExtraInformation: extra,
        ..RAWMOUSE::default()
    }
}

#[test]
fn the_wheel_is_read_signed_and_an_absolute_move_is_no_motion() {
    let down = mouse(raw_mouse(0, RI_MOUSE_WHEEL, 0xFF88, 0));
    assert_eq!(
        (down.wheel, down.motion, down.marked),
        (-120, Some((4, -3)), false)
    );
    let absolute = mouse(raw_mouse(MOUSE_MOVE_ABSOLUTE, 0, 0, MARKER));
    assert_eq!((absolute.motion, absolute.marked), (None, true));
}

fn raw_key(made: u16, vk: u16, extra: u32) -> RAWKEYBOARD {
    RAWKEYBOARD {
        MakeCode: made,
        Flags: u16::try_from(RI_KEY_BREAK).unwrap(),
        VKey: vk,
        ExtraInformation: extra,
        ..RAWKEYBOARD::default()
    }
}

#[test]
fn a_fake_prefix_is_no_key_and_the_marker_says_whose_a_key_is() {
    // The `E1 1D 45` of Pause comes with a 0x45 that is no NumLock.
    assert!(key(raw_key(0x45, NO_KEY, 0)).is_none());
    let mut prefix = raw_key(0x1d, NO_KEY, 0);
    prefix.Flags |= u16::try_from(RI_KEY_E1).unwrap();
    assert!(key(prefix).is_none());
    // A key the layout has no virtual key for: by its scan code.
    let katakana = auto_clicker_core::input::Key::new(93).unwrap();
    assert_eq!(
        key(raw_key(0x70, NO_KEY, 0)).map(|key| key.code),
        Some(katakana.code())
    );
    // F24, sent by the program and by another.
    let own = key(raw_key(0x76, 0x87, MARKER)).unwrap();
    let other = key(raw_key(0x76, 0x87, 0)).unwrap();
    let f24 = auto_clicker_core::input::Key::from_name("f24")
        .unwrap()
        .code();
    assert_eq!((own.code, own.down, own.marked), (f24, false, true));
    assert!(!other.marked);
}

fn devices(keyboard: bool, mouse: bool) -> Devices {
    Devices { keyboard, mouse }
}

#[test]
fn a_share_reads_its_devices_and_the_keyboard_stays_while_either_reads_it() {
    let none = Shares::default();
    assert_eq!(none.devices(), devices(false, false));
    let hotkeys = none.with(Holder::Hotkeys, true);
    assert_eq!(hotkeys.devices(), devices(true, false));
    let both = hotkeys.with(Holder::Recording, true);
    assert_eq!(both.devices(), devices(true, true));
    assert_eq!(
        both.with(Holder::Hotkeys, false).devices(),
        devices(true, true)
    );
    assert_eq!(
        both.with(Holder::Recording, false).devices(),
        devices(true, false)
    );
}

#[test]
fn a_removal_windows_refused_stays_registered_and_is_asked_again() {
    let refused = || io::Error::other("refused");
    // Both go, the mouse's refused: it stays, and says so.
    let mut asked = Vec::new();
    let (now, result) = reconcile(devices(true, true), devices(false, false), |device, on| {
        asked.push((device, on));
        match device {
            Device::Keyboard => Ok(()),
            Device::Mouse => Err(refused()),
        }
    });
    assert_eq!(asked, [(Device::Keyboard, false), (Device::Mouse, false)]);
    assert_eq!(now, devices(false, true));
    assert!(result.is_err());
    // Asked again, only for what differs; done once Windows agrees.
    let mut asked = Vec::new();
    let (now, result) = reconcile(now, devices(false, false), |device, on| {
        asked.push((device, on));
        Ok(())
    });
    assert_eq!(asked, [(Device::Mouse, false)]);
    assert_eq!(now, devices(false, false));
    assert!(result.is_ok());
    // A registration refused is not counted as made.
    let (now, result) =
        reconcile(
            devices(false, false),
            devices(true, true),
            |device, _| match device {
                Device::Keyboard => Ok(()),
                Device::Mouse => Err(refused()),
            },
        );
    assert_eq!(now, devices(true, false));
    assert!(result.is_err());
    // Nothing to change asks nothing.
    let (now, result) = reconcile(now, now, |_, _| panic!("asked"));
    assert_eq!(now, devices(true, false));
    assert!(result.is_ok());
}
