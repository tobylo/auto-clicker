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
