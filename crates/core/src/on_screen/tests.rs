//! What shows for each activity and switch (O01b, O01c), and the
//! follower that hands it to a display shown elsewhere.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::config::{Config, OnScreenSettings};
use crate::controller::{Activity, Hotkey, Routes};
use crate::digits::{CLICKING, RECORDING};

/// The view while `activity` runs, `on_screen` switching each part.
fn view_with(activity: Activity, on_screen: OnScreenSettings) -> View {
    let config = Config::default();
    View {
        activity,
        routes: Routes::default(),
        settings: config.clicker,
        hotkey: Hotkey::Bound(config.hotkeys.toggle_clicking),
        record_hotkey: Hotkey::Bound(config.hotkeys.toggle_recording),
        no_recording: None,
        play_hotkey: Hotkey::Bound(config.hotkeys.toggle_playback),
        playback: config.playback,
        on_screen,
        recordings: Arc::from([]),
        current: None,
        playing: None,
        notice: None,
        problems: Vec::new(),
    }
}

/// Everything switched on, the badges in `corner`.
fn all_on(corner: Corner) -> OnScreenSettings {
    OnScreenSettings {
        corner,
        ..OnScreenSettings::default()
    }
}

/// What the table expects to show: a countdown's label, a badge's mark,
/// or nothing.
fn shown(view: &View) -> Option<String> {
    wanted(view).map(|wanted| wanted.text().to_owned())
}

#[test]
fn what_shows_for_every_activity_with_each_switch_on_and_off() {
    use Activity::*;
    let on = OnScreenSettings::default();
    let off = |change: fn(&mut OnScreenSettings)| {
        let mut settings = on;
        change(&mut settings);
        settings
    };
    let switches = [
        ("all on", on),
        ("no countdown", off(|s| s.countdown = false)),
        ("no clicking", off(|s| s.clicking = false)),
        ("no recording", off(|s| s.recording = false)),
        ("no playback", off(|s| s.playback = false)),
        (
            "all off",
            off(|s| {
                s.countdown = false;
                s.clicking = false;
                s.recording = false;
                s.playback = false;
            }),
        ),
    ];
    // Each activity, what it shows with everything on, and the switch that
    // turns it off.
    let rows: [(Activity, Option<&str>, &str); 11] = [
        (Idle, None, ""),
        (StartingIn(5), Some("5"), "no countdown"),
        (WaitingForRelease, None, ""),
        (Opening, None, ""),
        (Clicking, Some("pointer"), "no clicking"),
        (RecordingIn(3), Some("3"), "no countdown"),
        (Recording, Some("dot"), "no recording"),
        (PlayingIn(120), Some("2m"), "no countdown"),
        (PlayWaitingForRelease, None, ""),
        (PlayOpening, None, ""),
        (Playing, Some("triangle"), "no playback"),
    ];
    for (activity, with_all, switch) in rows {
        for (name, settings) in switches {
            let expected = with_all.filter(|_| name != switch && name != "all off");
            let got = shown(&view_with(activity, settings));
            assert_eq!(got.as_deref(), expected, "{activity:?} with {name}");
        }
    }
    // The badge's colour is its job's, in the corner the settings name.
    let colour = |activity| match wanted(&view_with(activity, all_on(Corner::BottomRight))) {
        Some(Wanted::Badge { badge, corner }) => (badge.tile, corner),
        other => panic!("{activity:?}: {other:?}"),
    };
    assert_eq!(colour(Clicking), (CLICKING, Corner::BottomRight));
    assert_eq!(colour(Recording), (RECORDING, Corner::BottomRight));
    assert_eq!(colour(Playing), (CLICKING, Corner::BottomRight));
    // The countdown's colour is its job's too: red before a recording.
    let countdown = |activity| match wanted(&view_with(activity, all_on(Corner::TopLeft))) {
        Some(Wanted::Countdown { colour, .. }) => colour,
        other => panic!("{activity:?}: {other:?}"),
    };
    assert_eq!(countdown(StartingIn(5)), CLICKING);
    assert_eq!(countdown(RecordingIn(3)), RECORDING);
    assert_eq!(countdown(PlayingIn(4)), CLICKING);
}

/// A display that notes what it is handed, failing as told.
#[derive(Clone, Default)]
struct Display {
    shown: Arc<Mutex<Vec<Option<String>>>>,
    fails: Arc<Mutex<Vec<io::ErrorKind>>>,
}

impl Shows for Display {
    fn show(&self, wanted: Option<Wanted>) -> io::Result<()> {
        if let Some(kind) = self.fails.lock().unwrap().pop() {
            return Err(io::Error::from(kind));
        }
        let text = wanted.map(|wanted| wanted.text().to_owned());
        self.shown.lock().unwrap().push(text);
        Ok(())
    }
}

impl Display {
    fn taken(&self) -> Vec<Option<String>> {
        std::mem::take(&mut *self.shown.lock().unwrap())
    }
}

/// Lets the follower handle what was sent.
async fn settle() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

#[tokio::test]
async fn the_follower_hands_over_each_change_and_nothing_once_the_controller_goes() {
    use Activity::*;
    let on = OnScreenSettings::default();
    let (views, read) = watch::channel(view_with(Idle, on));
    let display = Display::default();
    let follower = tokio::spawn(follow(read, display.clone()));
    settle().await;
    // Idle shows nothing, and nothing showed: nothing is handed over.
    assert!(display.taken().is_empty());
    for (activity, handed) in [
        (StartingIn(3), vec![some("3")]),
        // The same show again (another part of the view changed).
        (StartingIn(3), vec![]),
        (StartingIn(2), vec![some("2")]),
        (WaitingForRelease, vec![None]),
        (Clicking, vec![some("pointer")]),
    ] {
        views.send_replace(view_with(activity, on));
        settle().await;
        assert_eq!(display.taken(), handed, "{activity:?}");
    }
    drop(views);
    follower.await.unwrap();
    assert_eq!(display.taken(), [None]);
}

#[tokio::test]
async fn a_show_that_failed_is_handed_over_again_and_a_display_gone_ends_the_follower() {
    use Activity::*;
    let on = OnScreenSettings::default();
    let display = Display::default();
    display.fails.lock().unwrap().push(io::ErrorKind::Other);
    let (views, read) = watch::channel(view_with(Recording, on));
    let follower = tokio::spawn(follow(read, display.clone()));
    settle().await;
    assert!(display.taken().is_empty());
    // The same show, after the failure: handed over again.
    views.send_replace(view_with(Recording, on));
    settle().await;
    assert_eq!(display.taken(), [some("dot")]);
    // Gone for good: the follower ends while the controller still runs.
    display
        .fails
        .lock()
        .unwrap()
        .push(io::ErrorKind::NotConnected);
    views.send_replace(view_with(Idle, on));
    tokio::time::timeout(Duration::from_secs(5), follower)
        .await
        .unwrap()
        .unwrap();
    assert!(display.taken().is_empty());
}

#[tokio::test]
async fn a_controller_that_goes_while_nothing_shows_hands_over_nothing() {
    let (views, read) = watch::channel(view_with(Activity::Idle, OnScreenSettings::default()));
    let display = Display::default();
    let follower = tokio::spawn(follow(read, display.clone()));
    settle().await;
    drop(views);
    follower.await.unwrap();
    assert!(display.taken().is_empty());
}

#[tokio::test]
async fn a_follower_dropped_with_the_controller_hides_what_it_showed() {
    let on = OnScreenSettings::default();
    let (views, read) = watch::channel(view_with(Activity::Clicking, on));
    let display = Display::default();
    let follower = tokio::spawn(follow(read, display.clone()));
    settle().await;
    assert_eq!(display.taken(), [some("pointer")]);
    // The controller ends without the follower seeing the views close.
    follower.abort();
    assert!(follower.await.unwrap_err().is_cancelled());
    assert_eq!(display.taken(), [None]);
    drop(views);
}
