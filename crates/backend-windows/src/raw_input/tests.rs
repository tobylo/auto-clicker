use windows_sys::Win32::UI::Input::{RAWKEYBOARD, RAWMOUSE, RAWMOUSE_0, RAWMOUSE_0_0};
use windows_sys::Win32::UI::WindowsAndMessaging::RI_MOUSE_WHEEL;

use auto_clicker_core::input::Key;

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

#[test]
fn a_mouse_event_lets_go_when_any_button_comes_up() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_LEFT_BUTTON_DOWN,
    };
    let lets_go = |flags| mouse(raw_mouse(0, flags, 0, 0)).lets_go();
    for up in [
        RI_MOUSE_LEFT_BUTTON_UP,
        RI_MOUSE_RIGHT_BUTTON_UP,
        RI_MOUSE_MIDDLE_BUTTON_UP,
        RI_MOUSE_BUTTON_4_UP,
        RI_MOUSE_BUTTON_5_UP,
    ] {
        assert!(lets_go(up), "{up:#x}");
    }
    for no in [
        0,
        RI_MOUSE_LEFT_BUTTON_DOWN,
        RI_MOUSE_BUTTON_4_DOWN,
        RI_MOUSE_WHEEL,
    ] {
        assert!(!lets_go(no), "{no:#x}");
    }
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
    let (now, result) = reconcile(
        devices(true, true),
        devices(false, false),
        &mut |device, on| {
            asked.push((device, on));
            match device {
                Device::Keyboard => Ok(()),
                Device::Mouse => Err(refused()),
            }
        },
    );
    assert_eq!(asked, [(Device::Keyboard, false), (Device::Mouse, false)]);
    assert_eq!(now, devices(false, true));
    assert!(result.is_err());
    // Asked again, only for what differs; done once Windows agrees.
    let mut asked = Vec::new();
    let (now, result) = reconcile(now, devices(false, false), &mut |device, on| {
        asked.push((device, on));
        Ok(())
    });
    assert_eq!(asked, [(Device::Mouse, false)]);
    assert_eq!(now, devices(false, false));
    assert!(result.is_ok());
    // A registration refused is not counted as made.
    let (now, result) = reconcile(
        devices(false, false),
        devices(true, true),
        &mut |device, _| match device {
            Device::Keyboard => Ok(()),
            Device::Mouse => Err(refused()),
        },
    );
    assert_eq!(now, devices(true, false));
    assert!(result.is_err());
    // Nothing to change asks nothing.
    let (now, result) = reconcile(now, now, &mut |_, _| panic!("asked"));
    assert_eq!(now, devices(true, false));
    assert!(result.is_ok());
}

/// What a test's Windows was asked, and refuses: removing `refusing`.
struct Asked {
    asked: Vec<(Device, bool)>,
    refusing: Option<(Device, bool)>,
}

impl Asked {
    fn new(refusing: Option<(Device, bool)>) -> Asked {
        Asked {
            asked: Vec::new(),
            refusing,
        }
    }

    fn change(&mut self) -> impl FnMut(Device, bool) -> io::Result<()> + '_ {
        |device, on| {
            self.asked.push((device, on));
            match self.refusing == Some((device, on)) {
                true => Err(io::Error::other("refused")),
                false => Ok(()),
            }
        }
    }
}

#[test]
fn a_claim_windows_refused_takes_back_what_it_registered_and_counts_nothing() {
    let mut windows = Asked::new(Some((Device::Mouse, true)));
    assert!(claim_by(Holder::Recording, &mut windows.change()).is_err());
    assert_eq!(
        windows.asked,
        [
            (Device::Keyboard, true),
            (Device::Mouse, true),
            (Device::Keyboard, false)
        ]
    );
    assert_eq!(REGISTERED.get(), devices(false, false));
    assert_eq!(SHARES.get(), Shares::default());
    // The hotkeys' claim stands, and a recording's refused one leaves it.
    let mut windows = Asked::new(None);
    claim_by(Holder::Hotkeys, &mut windows.change()).unwrap();
    let mut windows = Asked::new(Some((Device::Mouse, true)));
    assert!(claim_by(Holder::Recording, &mut windows.change()).is_err());
    assert_eq!(windows.asked, [(Device::Mouse, true)]);
    assert_eq!(REGISTERED.get(), devices(true, false));
    assert_eq!(SHARES.get(), Shares::default().with(Holder::Hotkeys, true));
}

#[test]
fn a_removal_refused_at_a_release_is_tried_again_at_each_event_until_it_goes() {
    let mut windows = Asked::new(None);
    claim_by(Holder::Recording, &mut windows.change()).unwrap();
    let mut windows = Asked::new(Some((Device::Mouse, false)));
    release_by(Holder::Recording, &mut windows.change());
    assert_eq!(REGISTERED.get(), devices(false, true));
    // Refused again at the next event; asked only for the mouse.
    let mut windows = Asked::new(Some((Device::Mouse, false)));
    settle_by(&mut windows.change());
    assert_eq!(windows.asked, [(Device::Mouse, false)]);
    let mut windows = Asked::new(None);
    settle_by(&mut windows.change());
    assert_eq!(windows.asked, [(Device::Mouse, false)]);
    assert_eq!(REGISTERED.get(), devices(false, false));
    // Then nothing is asked.
    let mut windows = Asked::new(None);
    settle_by(&mut windows.change());
    assert!(windows.asked.is_empty());
}

#[test]
fn a_key_sent_by_its_virtual_key_alone_takes_the_layouts_scan_code() {
    // F7, which is at the same place on every layout.
    assert_eq!(scan_code(0, 0, 0x76), Some((0x41, false)));
    // Right Ctrl and the left Windows key, which the layout gives with E0.
    assert_eq!(scan_code(0, 0, 0xa3), Some((0x1d, true)));
    assert_eq!(scan_code(0, 0, 0x5b), Some((0x5b, true)));
    // A virtual key the layout has no scan code for.
    assert_eq!(scan_code(0, 0, 0xff), None);
    // A scan code given is kept, E0 from the flags.
    assert_eq!(scan_code(0x4d, RI_KEY_E0, 0), Some((0x4d, true)));
}

#[test]
fn a_navigation_key_sent_by_its_virtual_key_alone_is_itself_not_the_keypads() {
    let named = |name| Key::from_name(name).unwrap();
    let read = |flags, vk: u16| {
        let (scan, extended) = scan_code(0, flags, vk)?;
        received_key(scan, extended, vk)
    };
    let navigation = [
        (VK_RIGHT, "right"),
        (VK_LEFT, "left"),
        (VK_UP, "up"),
        (VK_DOWN, "down"),
        (VK_HOME, "home"),
        (VK_END, "end"),
        (VK_PRIOR, "pageup"),
        (VK_NEXT, "pagedown"),
        (VK_INSERT, "insert"),
        (VK_DELETE, "delete"),
    ];
    for (vk, name) in navigation {
        assert_eq!(read(0, vk), Some(named(name)), "{name}");
        assert_eq!(read(RI_KEY_E0, vk), Some(named(name)), "{name}");
    }
    // Enter alone is Enter; with the extended flag, the keypad's.
    assert_eq!(read(0, 0x0d), Some(named("enter")));
    assert_eq!(read(RI_KEY_E0, 0x0d), Some(named("kpenter")));
}

#[test]
fn a_press_reads_as_down_and_a_fake_shift_is_no_key() {
    let mut press = raw_key(0x76, 0x87, 0);
    press.Flags = 0;
    assert!(key(press).unwrap().down);
    // The `E0 2A` Windows puts around an extended key.
    let mut fake = raw_key(0x2a, NO_KEY, 0);
    fake.Flags |= u16::try_from(RI_KEY_E0).unwrap();
    assert!(key(fake).is_none());
}

#[test]
fn a_claim_stands_when_only_an_old_removal_is_refused_again() {
    // A recording's mouse Windows would not remove.
    let mut windows = Asked::new(None);
    claim_by(Holder::Recording, &mut windows.change()).unwrap();
    let mut windows = Asked::new(Some((Device::Mouse, false)));
    release_by(Holder::Recording, &mut windows.change());
    assert_eq!(REGISTERED.get(), devices(false, true));
    // The hotkeys' keyboard registers; the mouse is refused again.
    let mut windows = Asked::new(Some((Device::Mouse, false)));
    claim_by(Holder::Hotkeys, &mut windows.change()).unwrap();
    assert_eq!(
        windows.asked,
        [(Device::Keyboard, true), (Device::Mouse, false)]
    );
    assert_eq!(REGISTERED.get(), devices(true, true));
    assert_eq!(SHARES.get(), Shares::default().with(Holder::Hotkeys, true));
}

#[test]
fn a_keyboard_overrun_is_input_lost() {
    assert!(overrun(raw_key(0xff, 0, 0)));
    assert!(!overrun(raw_key(0x1e, 0x41, 0)));
}
