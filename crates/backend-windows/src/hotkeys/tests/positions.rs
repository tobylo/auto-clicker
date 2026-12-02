//! Where the recording's positions go among what the thread heard, and
//! when (WN09c): no device needed.

use std::sync::Arc;
use std::time::{Duration, Instant};

use auto_clicker_core::hotkeys::Action;
use auto_clicker_core::recording::{Heard, KeyInput, Layout, Output, Point, Rect};

use super::{fired_event, heard_key};
use crate::hotkeys::{
    At, RecordSink, Recorded, Sent, before_the_stop, deliver, read_before_the_stop, recording,
    stamp,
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
    // Another hotkey's press, or none: no stop.
    let other = [
        heard_motion(),
        heard_key(64, true, Some(Action::TogglePlayback), 0),
    ];
    assert_eq!(before_the_stop(&other), None);
    assert_eq!(before_the_stop(&[heard_motion()]), None);
}

#[test]
fn the_stop_reads_against_the_recording_as_it_was_right_before_its_press() {
    let rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let screens = Arc::new(Layout::new(vec![Output::new(rect, 1000).unwrap()]).unwrap());
    let point = |x| Point { x, y: 1 };
    let read = |x| {
        Some(Placed {
            point: point(x),
            on: Arc::clone(&screens),
        })
    };
    // The recording's mark after an event at `tick` that left the
    // pointer at `x`, or hidden.
    let mark = |tick, x: Option<u32>| {
        let mut mark = recording::Mark::default();
        mark.followed_by(tick);
        match x {
            Some(x) => mark.sent(point(x), &screens),
            None => {
                mark.place(None);
            }
        }
        Sent::Mark(1, mark)
    };
    let stop = Action::ToggleRecording;
    // Drained with the stop: an event at 100 with the pointer at 5, the
    // press, then its key's release at 200 with the pointer at 9.
    let drained = |before: Sent| {
        vec![
            heard_key(30, true, None, 100),
            before,
            heard_key(64, true, Some(stop), 150),
            heard_key(64, false, None, 200),
            mark(200, Some(9)),
        ]
    };
    let before_the_press = |sent: &[Sent]| match &sent[2] {
        Sent::Heard(_, 1, Heard::Position { point, .. }, At::After(after)) => {
            Some((*point, *after))
        }
        _ => None,
    };
    // Where the pointer was before the press: not sent again, though it
    // was not the last drained.
    let mut sent = drained(mark(100, Some(5)));
    read_before_the_stop(&mut sent, None, read(5), 150);
    assert_eq!(sent.len(), 5);
    // Elsewhere: right before the press, after the event before it.
    let mut sent = drained(mark(100, Some(5)));
    read_before_the_stop(&mut sent, None, read(7), 150);
    assert_eq!(before_the_press(&sent), Some((point(7), 100)));
    // Read hidden before the press: at the press's own time, and even
    // where the pointer was before it hid.
    let mut sent = drained(mark(100, None));
    read_before_the_stop(&mut sent, None, read(5), 150);
    assert_eq!(before_the_press(&sent), Some((point(5), 150)));
    // Another recording's mark counts for nothing; nothing drained before
    // the press: the mark from before the drain.
    let mut before_drain = recording::Mark::default();
    before_drain.followed_by(80);
    before_drain.sent(point(7), &screens);
    let other = match mark(120, Some(3)) {
        Sent::Mark(_, mark) => Sent::Mark(2, mark),
        sent => sent,
    };
    let mut sent = vec![other, heard_key(64, true, Some(stop), 150)];
    read_before_the_stop(&mut sent, Some((1, before_drain.clone())), read(7), 150);
    assert_eq!(sent.len(), 2);
    read_before_the_stop(&mut sent, Some((1, before_drain)), read(8), 150);
    assert!(matches!(sent[1], Sent::Heard(_, 1, _, At::After(80))));
    // Hidden at the stop: nothing.
    let mut sent = drained(mark(100, Some(5)));
    read_before_the_stop(&mut sent, None, None, 150);
    assert_eq!(sent.len(), 5);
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
    // Another recording's does not take it.
    deliver(vec![key(1, 200)]);
    std::thread::sleep(Duration::from_millis(30));
    deliver(vec![motion(2, 200)]);
    let instants = instants.lock().unwrap();
    assert_eq!(instants[0].1, instants[1].1);
    assert_ne!(instants[2].1, instants[3].1);
}
