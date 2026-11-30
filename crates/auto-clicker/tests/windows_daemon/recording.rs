//! Recording in the daemon (#142): a recording made by its hotkey keeps
//! what the user did and leaves the hotkey out, also behind a window that
//! turns hotkeys off, and plays back to the same clicks.

use super::*;

/// F13's scan code: a key no program acts on.
const F13: u16 = 0x64;

/// The recordings the daemon saved, but the one [`with_hotkeys`] put there.
fn saved(home: &Home) -> Vec<String> {
    let recordings = home.0.join(r"local\auto-clicker\recordings");
    let mut saved: Vec<String> = std::fs::read_dir(recordings)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name()?.to_str()?.to_owned();
            (name.ends_with(".json") && name != HELD_F13).then(|| std::fs::read_to_string(path))
        })
        .collect::<Result<_, _>>()
        .unwrap();
    saved.sort();
    saved
}

/// How many times `recording` has `change` of `what`.
fn count(recording: &str, change: &str, what: &str) -> usize {
    recording
        .matches(&format!(r#""{change}","{what}"]"#))
        .count()
}

#[test]
#[ignore = "records and plays into the desktop by hotkey: run in the WN01 VM through `vm run`"]
fn a_recording_by_hotkey_keeps_the_users_clicks_and_keys_and_leaves_its_hotkey_out() {
    for no_hotkeys in [false, true] {
        let what = if no_hotkeys {
            "record-nohotkeys"
        } else {
            "record"
        };
        let (home, daemon) = with_hotkeys(what, HOLD_F13);
        let pid = daemon.process();
        let icon = promoted_icon(pid);
        // At idle a window that turns hotkeys off keeps every hotkey from
        // Windows, so the recording starts behind a plain one.
        let plain = in_front(false);
        combination(F7);
        popup_once(pid, icon, |text| titled(text, "recording", "spelar in"));
        let front = match no_hotkeys {
            true => {
                drop(plain);
                in_front(true)
            }
            false => plain,
        };
        let centre = front.area().centre();
        desktop::click(centre, desktop::Button::Left).unwrap();
        key(F13, true);
        key(F13, false);
        sleep(Duration::from_millis(300));
        combination(F7);
        let recording = wait_for("the recording saved", || saved(&home).pop());
        println!("hotkeys off: {no_hotkeys}: {recording}");
        // The clicks: the one that brought the game in front, if it was
        // clicked, and the test's.
        let clicks = if no_hotkeys { 2 } else { 1 };
        assert_eq!(
            count(&recording, "press", "BTN_LEFT"),
            clicks,
            "{recording}"
        );
        assert_eq!(
            count(&recording, "release", "BTN_LEFT"),
            clicks,
            "{recording}"
        );
        assert_eq!(count(&recording, "press", "KEY_F13"), 1, "{recording}");
        assert_eq!(count(&recording, "release", "KEY_F13"), 1, "{recording}");
        for hotkey in ["KEY_F7", "KEY_LEFTCTRL", "KEY_LEFTSHIFT"] {
            assert!(!recording.contains(hotkey), "{hotkey} in {recording}");
        }
        // It plays back to the same clicks, where the pointer is (its
        // positions come with WN09c), from its hotkey, which at idle needs
        // a plain window in front.
        let front = match no_hotkeys {
            true => {
                drop(front);
                in_front(false)
            }
            false => front,
        };
        // The click that brought it in front is in before counting.
        sleep(REOPEN);
        let (ups, keys) = (desktop::Front::left_ups(), desktop::Front::key_ups(VK_F13));
        combination(F8);
        wait_for("the recorded key played", || {
            (desktop::Front::key_ups(VK_F13) - keys == 1).then_some(())
        });
        sleep(Duration::from_millis(300));
        let clicked = usize::try_from(desktop::Front::left_ups() - ups).unwrap();
        assert_eq!(clicked, clicks, "hotkeys off: {no_hotkeys}");
        assert!(front.in_front(), "the window lost the focus");
        drop(front);
        drop(home);
    }
}
