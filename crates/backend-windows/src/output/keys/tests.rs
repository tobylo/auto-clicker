use std::collections::HashMap;

use super::*;

fn named_keys() -> Vec<Key> {
    Key::CODES
        .filter_map(Key::new)
        .filter(|key| key.name().is_some())
        .collect()
}

fn named(name: &str) -> Key {
    Key::from_name(name).unwrap()
}

/// What Windows reports for a key sent as `code`: a scan code comes back as
/// itself with no virtual key yet, and Pause as its virtual key with
/// NumLock's scan code.
fn received(code: Code) -> (u8, bool, u16) {
    match code {
        Code::Scan { scan, extended } => (scan, extended, 0),
        Code::Virtual(virtual_key) => (0x45, false, virtual_key),
    }
}

#[test]
fn the_table_is_in_code_order_with_each_code_once() {
    assert!(TABLE.windows(2).all(|pair| pair[0].0 < pair[1].0));
    assert!(TABLE.iter().all(|&(code, _)| Key::new(code).is_some()));
}

#[test]
fn every_named_key_has_a_windows_key_and_reads_back_as_itself() {
    let keys = named_keys();
    assert_eq!(keys.len(), 117, "config's key names changed");
    for each in keys {
        let name = each.name();
        let sent = code(each).unwrap_or_else(|| panic!("{name:?} has no Windows key"));
        let (scan, extended, virtual_key) = received(sent);
        assert_eq!(key(scan, extended, virtual_key), Some(each), "{name:?}");
    }
}

#[test]
fn every_key_in_the_table_reads_back_as_itself_unless_shadowed() {
    for &(linux, sent) in TABLE {
        let (scan, extended, virtual_key) = received(sent);
        let back = key(scan, extended, virtual_key).map(Key::code);
        if SHADOWED.contains(&linux) {
            assert_ne!(back, Some(linux), "{linux} is listed as shadowed");
        } else {
            assert_eq!(back, Some(linux));
        }
    }
}

#[test]
fn only_the_shadowed_keys_share_a_scan_code() {
    let mut sharing: HashMap<Code, Vec<u16>> = HashMap::new();
    for &(linux, sent) in TABLE {
        sharing.entry(sent).or_default().push(linux);
    }
    let mut shared: Vec<Vec<u16>> = sharing
        .into_values()
        .filter(|codes| codes.len() > 1)
        .collect();
    shared.sort();
    // Zenkaku/Hankaku (LANG5) and F24.
    assert_eq!(shared, vec![vec![85, 194]]);
}

#[test]
fn keys_go_as_x03_measured() {
    let cases = [
        ("numlock", plain(0x45)),
        ("pause", Code::Virtual(VK_PAUSE)),
        ("sysrq", extended(0x37)),
        ("f13", plain(0x64)),
        ("f24", plain(0x76)),
        ("rightctrl", extended(0x1d)),
        ("rightalt", extended(0x38)),
        ("kpenter", extended(0x1c)),
        ("kpslash", extended(0x35)),
        ("kpasterisk", plain(0x37)),
        ("up", extended(0x48)),
        ("kp8", plain(0x48)),
        ("leftmeta", extended(0x5b)),
        ("rightmeta", extended(0x5c)),
        ("compose", extended(0x5d)),
        ("102nd", plain(0x56)),
        ("backslash", plain(0x2b)),
    ];
    for (name, expected) in cases {
        assert_eq!(code(named(name)), Some(expected), "{name}");
    }
}

#[test]
fn numlock_reads_back_with_or_without_the_extended_flag() {
    assert_eq!(key(0x45, false, 0), Some(named("numlock")));
    assert_eq!(key(0x45, true, 0), Some(named("numlock")));
}

#[test]
fn alt_printscreen_and_ctrl_pause_read_back_as_the_keys_they_are() {
    // As a keyboard gives them (measured in the WN01 VM).
    assert_eq!(key(0x54, false, 0x2c), Some(named("sysrq")));
    assert_eq!(key(0x46, true, 0x03), Some(named("pause")));
    // ScrollLock keeps its own plain 0x46, and SysRq its E0 37.
    assert_eq!(key(0x46, false, 0x91), Some(named("scrolllock")));
    assert_eq!(key(0x37, true, 0x2c), Some(named("sysrq")));
    // No key is sent as either code.
    // Scroll Lock sent by its virtual key with the extended flag is no
    // Pause; a window message's code with no virtual key is.
    assert_eq!(key(0x46, true, 0x91), Some(named("scrolllock")));
    // Another key a layout gives Scroll Lock's virtual key stays itself.
    assert_eq!(key(0x3a, false, 0x91), Some(named("capslock")));
    assert_eq!(key(0x46, true, 0), Some(named("pause")));
    // Raw input's value for no virtual key counts as none.
    assert_eq!(key(0x46, true, 0xff), Some(named("pause")));
    assert_eq!(key(0x54, false, 0xff), Some(named("sysrq")));
    for (sent, _, _) in RECEIVED_AS {
        assert!(TABLE.iter().all(|(_, code)| code != sent), "{sent:?}");
    }
}

#[test]
fn a_key_windows_lacks_has_no_code() {
    // KEY_MACRO and KEY_PROG1: recordable on Linux, no key on Windows.
    for code_without in [112, 148] {
        assert_eq!(code(Key::new(code_without).unwrap()), None);
    }
    assert_eq!(key(0x00, false, 0), None);
}

#[test]
fn a_window_messages_scan_code_reads_back_as_its_key() {
    let cases = [
        (0x1e, Some("a")),
        (0x1d, Some("leftctrl")),
        (0xe01d, Some("rightctrl")),
        (0x1c, Some("enter")),
        (0xe01c, Some("kpenter")),
        (0xe048, Some("up")),
        (0x48, Some("kp8")),
        // Pause and NumLock, as winit and window messages tell them.
        (0x45, Some("pause")),
        (0xe045, Some("numlock")),
        // Alt+PrintScreen and Ctrl+Pause.
        (0x54, Some("sysrq")),
        (0xe046, Some("pause")),
        (0x40, Some("f6")),
        // Only an E0 prefix, and only a scan code the table has.
        (0xe11d, None),
        (0x0100, None),
        (0x00, None),
    ];
    for (scan_code, expected) in cases {
        assert_eq!(
            window_message_key(scan_code),
            expected.map(named),
            "{scan_code:#x}"
        );
    }
}
