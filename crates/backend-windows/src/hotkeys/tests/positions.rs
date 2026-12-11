//! Where the recording's positions go among what the thread heard, and
//! when (WN09c): no device needed.

use std::sync::Arc;
use std::time::{Duration, Instant};

use auto_clicker_core::hotkeys::Action;
use auto_clicker_core::recording::{Heard, KeyInput, Layout, Output, Point, Rect};

use super::{fired_event, heard_key};
use crate::hotkeys::{
    At, RecordSink, Recorded, Sent, before_the_stop, deliver, read_before_the_stop, stamp,
};
use crate::pointer::Placed;

#[test]
fn a_position_goes_at_the_very_instant_of_the_event_before_it() {
    let now = Instant::now();
    let ago = |millis| now.checked_sub(Duration::from_millis(millis)).unwrap();
    let clock = (1_000, now);
    let heard = Some((1, 960, ago(37)));
    let cases = [
        // A tick goes by how long ago it was.
        (At::Tick(990), 1, None, 10),
        // After the event of tick 960, heard last by the same recording at
        // an instant a tick's clock cannot give again: at that instant.
        (At::After(960), 1, heard, 37),
        // After an event heard as nothing (an absolute move), or another
        // recording's, or none: by its tick.
        (At::After(980), 1, heard, 20),
        (At::After(960), 2, heard, 40),
        (At::After(960), 1, None, 40),
    ];
    for (time, id, last, millis) in cases {
        assert_eq!(stamp(time, id, clock, last), ago(millis), "{millis}");
    }
}

/// Motion the recording heard, sent nowhere.
fn heard_motion() -> Sent {
    let nowhere: RecordSink = Arc::new(|_, _| {});
    Sent::Heard(nowhere, 1, Heard::Motion { dx: 1, dy: 0 }, At::Tick(0))
}

#[test]
fn the_stop_reads_once_more_right_before_its_press() {
    let stop = Action::ToggleRecording;
    let press = || heard_key(64, true, Some(stop), 0);
    let key = || heard_key(30, false, None, 0);
    // After the moves and keys before it, right before its press.
    let sent = [heard_motion(), key(), press(), fired_event(stop)];
    assert_eq!(before_the_stop(&sent), Some(2));
    // Wherever the press was placed among what was drained with it.
    let sent = [press(), heard_motion(), key(), fired_event(stop)];
    assert_eq!(before_the_stop(&sent), Some(0));
    // An earlier stop from raw input, its release, then the hotkey's own
    // press: before the hotkey's.
    let sent = [press(), key(), heard_motion(), press(), fired_event(stop)];
    assert_eq!(before_the_stop(&sent), Some(3));
    // Another hotkey's press, or none: no stop.
    let other = [
        heard_motion(),
        heard_key(64, true, Some(Action::TogglePlayback), 0),
    ];
    assert_eq!(before_the_stop(&other), None);
    assert_eq!(before_the_stop(&[heard_motion()]), None);
}

#[test]
fn the_stop_read_goes_right_before_its_press_at_its_own_time() {
    let rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let screens = Arc::new(Layout::new(vec![Output::new(rect, 1000).unwrap()]).unwrap());
    let read = || {
        Some(Placed {
            point: Point { x: 5, y: 1 },
            on: Arc::clone(&screens),
            notice: 0,
        })
    };
    let stop = Action::ToggleRecording;
    // Drained with the stop: a key before its press, and its release after.
    let drained = || {
        vec![
            heard_key(30, true, None, 100),
            heard_key(64, true, Some(stop), 150),
            heard_key(64, false, None, 200),
        ]
    };
    // Sent even where the last position was, at the press's own time.
    let mut sent = drained();
    read_before_the_stop(&mut sent, read());
    assert!(
        matches!(&sent[1], Sent::Heard(_, 1, Heard::Position { point, .. }, At::Tick(150)) if point.x == 5),
        "{:?}",
        sent.len()
    );
    assert_eq!(sent[2].firing(), Some(stop));
    // Hidden at the stop, or no stop press: nothing.
    let mut sent = drained();
    read_before_the_stop(&mut sent, None);
    assert_eq!(sent.len(), 3);
    let mut sent = vec![heard_key(30, true, None, 100)];
    read_before_the_stop(&mut sent, read());
    assert_eq!(sent.len(), 1);
}

#[test]
fn a_position_delivered_after_its_event_goes_at_that_events_instant() {
    use std::sync::Mutex;

    let instants: Arc<Mutex<Vec<(u64, Instant)>>> = Arc::default();
    let got = Arc::clone(&instants);
    let sink: RecordSink = Arc::new(move |id, recorded| {
        if let Recorded::Heard(_, when) = recorded {
            got.lock().unwrap().push((id, when));
        }
    });
    let key = |id, tick| {
        let heard = Heard::Key(KeyInput::new(30, true));
        Sent::Heard(Arc::clone(&sink), id, heard, At::Tick(tick))
    };
    let motion = |id, after| {
        let heard = Heard::Motion { dx: 1, dy: 0 };
        Sent::Heard(Arc::clone(&sink), id, heard, At::After(after))
    };
    // The event, then later, in another delivery, what goes after it.
    deliver(vec![key(1, 100)]);
    std::thread::sleep(Duration::from_millis(30));
    deliver(vec![motion(1, 100)]);
    // Another recording's does not take it: an instant no tick count
    // gives (an hour ahead) is left where it is.
    let ahead = Instant::now() + Duration::from_secs(3_600);
    crate::hotkeys::LAST_HEARD.set(Some((1, 200, ahead)));
    deliver(vec![motion(2, 200)]);
    let instants = instants.lock().unwrap();
    assert_eq!(instants[0].1, instants[1].1);
    assert_eq!(instants[2].0, 2);
    assert!(instants[2].1 < ahead, "{:?}", instants[2]);
}
