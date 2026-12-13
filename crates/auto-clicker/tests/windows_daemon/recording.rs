//! Recording in the daemon (#142): a recording made by its hotkey keeps
//! what the user did and leaves the hotkey out, also behind a window that
//! turns hotkeys off, and plays back to the same clicks, at the same places
//! (WN09c).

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

/// What a recording holds, without its keys: how many positions, moves,
/// presses and releases, and where its positions came from. Test output
/// never shows what was typed.
fn shape(recording: &str) -> String {
    let changes = |change: &str| recording.matches(&format!(r#","{change}""#)).count();
    format!(
        "{} at, {} move, {} press, {} release, windows positions: {}",
        changes("at"),
        changes("move"),
        changes("press"),
        changes("release"),
        recording.contains(r#""positions_from":"windows""#)
    )
}

/// A recording's entries the tests count: what happened, to which key.
const PRESS_LEFT: &str = r#""press","BTN_LEFT"]"#;
const RELEASE_LEFT: &str = r#""release","BTN_LEFT"]"#;
const PRESS_F13: &str = r#""press","KEY_F13"]"#;
const RELEASE_F13: &str = r#""release","KEY_F13"]"#;

/// Asserts `recording` has `entry` `times` times, saying only its shape
/// when it does not.
fn has(recording: &str, entry: &str, times: usize) {
    assert_eq!(
        recording.matches(entry).count(),
        times,
        "{}",
        shape(recording)
    );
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
        println!("hotkeys off: {no_hotkeys}: {}", shape(&recording));
        // The clicks: the one that brought the game in front, if it was
        // clicked, and the test's.
        let clicks = if no_hotkeys { 2 } else { 1 };
        has(&recording, PRESS_LEFT, clicks);
        has(&recording, RELEASE_LEFT, clicks);
        has(&recording, PRESS_F13, 1);
        has(&recording, RELEASE_F13, 1);
        for hotkey in ["KEY_F7", "KEY_LEFTCTRL", "KEY_LEFTSHIFT"] {
            assert!(!recording.contains(hotkey), "{hotkey} in the recording");
        }
        // It plays back to the same clicks from its hotkey, which at idle
        // needs a plain window in front (where they land:
        // `a_recording_replays_to_the_same_clicks_at_the_same_places`).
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

/// A move by (`x`, `y`) counts.
fn by(x: i32, y: i32) -> desktop::Point {
    desktop::Point { x, y }
}

/// The left button-downs (`true`) and button-ups the test's windows heard
/// after the first `since`, with where each was.
fn clicked_since(since: usize) -> Vec<(bool, desktop::Point)> {
    desktop::Front::left_button_at().split_off(since)
}

#[test]
#[ignore = "records and plays clicks at places in the desktop: run in the WN01 VM through `vm run`, and on the PC (125 %) through `pc run`"]
fn a_recording_replays_to_the_same_clicks_at_the_same_places() {
    // The daemon's physical pixels: this process reads where clicks land
    // in them too. Set once per process: refused when set already, so what
    // counts is that it is so.
    let _ = auto_clicker_backend_windows::become_per_monitor_aware();
    assert!(
        auto_clicker_backend_windows::per_monitor_aware(),
        "the test reads scaled pixels: a click could pass on the wrong one"
    );
    let (home, daemon) = with_hotkeys("record-places", HOLD_F13);
    let pid = daemon.process();
    let icon = promoted_icon(pid);
    let front = in_front(false);
    let corner = front.area();
    combination(F7);
    // Read with the pointer on the tray icon: it goes back to the window.
    popup_once(pid, icon, |text| titled(text, "recording", "spelar in"));
    desktop::move_pointer(desktop::Point {
        x: corner.left + 150,
        y: corner.top + 150,
    })
    .unwrap();
    assert!(front.in_front(), "the window lost the focus");
    let since = desktop::Front::left_button_at().len();
    // Moves as a mouse makes them, then a click where they left the
    // pointer, with no motion of its own.
    for _ in 0..3 {
        desktop::move_by(by(30, 10)).unwrap();
        sleep(Duration::from_millis(30));
    }
    sleep(Duration::from_millis(200));
    desktop::click(desktop::pointer().unwrap(), desktop::Button::Left).unwrap();
    sleep(Duration::from_millis(200));
    // More moves, and a click whose press comes with a move.
    for _ in 0..2 {
        desktop::move_by(by(40, 30)).unwrap();
        sleep(Duration::from_millis(30));
    }
    desktop::click_moving(by(25, 15)).unwrap();
    sleep(Duration::from_millis(200));
    // A last move, which only the stop's read places.
    desktop::move_by(by(-60, 40)).unwrap();
    sleep(Duration::from_millis(200));
    let ended_at = desktop::pointer().unwrap();
    let clicked = clicked_since(since);
    // Each click's press and release, where each went.
    assert_eq!(clicked.len(), 4, "{clicked:?}");
    combination(F7);
    let recording = wait_for("the recording saved", || saved(&home).pop());
    println!("recorded: {}", shape(&recording));
    assert!(
        recording.contains(r#""positions_from":"windows""#),
        "{}",
        shape(&recording)
    );
    // From elsewhere, it plays back to the same clicks at the same places,
    // and leaves the pointer where the recording's last move did.
    desktop::move_pointer(desktop::Point {
        x: corner.left + 500,
        y: corner.top + 400,
    })
    .unwrap();
    sleep(REOPEN);
    let since = desktop::Front::left_button_at().len();
    combination(F8);
    let played = wait_for("the recorded clicks played", || {
        let played = clicked_since(since);
        (played.len() == clicked.len()).then_some(played)
    });
    assert_eq!(played, clicked);
    wait_for("the pointer where the recording left it", || {
        (desktop::pointer().unwrap() == ended_at).then_some(())
    });
    assert!(front.in_front(), "the window lost the focus");
    drop(front);
    drop(home);
}

#[test]
#[ignore = "records behind a window that hides the pointer: run in the WN01 VM through `vm run`"]
fn no_position_is_recorded_while_the_pointer_is_hidden() {
    let _ = auto_clicker_backend_windows::become_per_monitor_aware();
    let (home, daemon) = with_hotkeys("record-hidden", HOLD_F13);
    let pid = daemon.process();
    let icon = promoted_icon(pid);
    // Shown over a plain window, the pointer's moves have positions; over a
    // window that hides it, as a game holding it does, they have none.
    for hiding in [false, true] {
        let front = match hiding {
            true => hiding_in_front(),
            false => in_front(false),
        };
        let before = names(&home);
        combination(F7);
        // Read with the pointer on the tray icon: it goes back over the
        // window.
        popup_once(pid, icon, |text| titled(text, "recording", "spelar in"));
        desktop::move_pointer(front.area().centre()).unwrap();
        for _ in 0..4 {
            desktop::move_by(by(20, 10)).unwrap();
            sleep(Duration::from_millis(30));
        }
        desktop::click_moving(by(5, 5)).unwrap();
        sleep(Duration::from_millis(200));
        combination(F7);
        let recording = wait_for("the recording saved", || newer(&home, &before));
        println!("hiding: {hiding}: {}", shape(&recording));
        assert!(recording.contains(r#""move""#), "{}", shape(&recording));
        has(&recording, PRESS_LEFT, 1);
        // The pointer was on the tray icon before it came over the window:
        // where it was then is a position like any other.
        let over_the_window = &recording[recording.find(r#""move""#).unwrap()..];
        assert_eq!(
            over_the_window.contains(r#""at""#),
            !hiding,
            "{}",
            shape(&recording)
        );
        drop(front);
    }
    drop(home);
}

/// A window of the test's own that hides the pointer, clicked so it is in
/// front.
fn hiding_in_front() -> desktop::Front {
    let front = desktop::Front::open_hiding().unwrap();
    sleep(REOPEN);
    desktop::click(front.area().centre(), desktop::Button::Left).unwrap();
    wait_for("the hiding window in front", || {
        front.in_front().then_some(())
    });
    front
}

/// `ERROR_SHARING_VIOLATION`.
const SHARING_VIOLATION: i32 = 32;

/// The names of the recordings saved so far.
fn names(home: &Home) -> Vec<std::ffi::OsString> {
    let recordings = home.0.join(r"local\auto-clicker\recordings");
    std::fs::read_dir(recordings)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect()
}

/// The recording saved since the names `before` were read, once there is
/// one. Nothing is removed.
fn newer(home: &Home, before: &[std::ffi::OsString]) -> Option<String> {
    let recordings = home.0.join(r"local\auto-clicker\recordings");
    // A recording is written under another name first, then renamed.
    let saved = |name: &std::ffi::OsString| name.to_string_lossy().ends_with(".json");
    let name = names(home)
        .into_iter()
        .find(|name| saved(name) && !before.contains(name))?;
    let path = recordings.join(name);
    match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        // Another program holding it open for a moment: read it again.
        Err(err) if err.raw_os_error() == Some(SHARING_VIOLATION) => None,
        Err(err) => panic!("{}: {err}", path.display()),
    }
}
