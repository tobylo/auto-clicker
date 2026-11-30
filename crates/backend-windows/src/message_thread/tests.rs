use std::time::Instant;

use windows_sys::Win32::System::RemoteDesktop::WTSSessionInfoEx;
use windows_sys::Win32::UI::WindowsAndMessaging::{WM_NULL, WTS_SESSION_LOGON};

use super::*;
use crate::tray::tests::content;

/// Long enough for any event to arrive on a slow runner.
pub(crate) const ARRIVAL: Duration = Duration::from_secs(10);
/// How long a quit may take: far above what it does, far below forever.
pub(crate) const JOIN: Duration = Duration::from_secs(5);

/// A message thread whose events arrive on a channel.
pub(crate) fn started() -> (MessageThread, mpsc::Receiver<WindowEvent>) {
    let (events, received) = mpsc::channel();
    let thread = MessageThread::spawn(
        move |event| {
            let _ = events.send(event);
        },
        ARRIVAL,
    )
    .unwrap();
    (thread, received)
}

/// Sends `message` to `remote`'s window and waits for its answer, at most
/// [`ARRIVAL`]: for a test to hand it what Windows only sends.
#[allow(unsafe_code)]
pub(crate) fn send(
    remote: &Remote,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> io::Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW};
    let Some(Window(hwnd)) = *remote
        .0
        .window
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
    else {
        return Err(io::Error::from(io::ErrorKind::NotConnected));
    };
    let within = u32::try_from(ARRIVAL.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: the thread's window, which answers without taking the
    // window's lock (released above); `lparam` is the caller's, alive
    // for the call; no result is asked for.
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            message,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG,
            within,
            null_mut(),
        )
    };
    if sent == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What a test follows of an event; `None` for what Windows sends on its
/// own (the session's and the display's state, other messages), which
/// differs between a runner and a desktop.
fn followed(event: &WindowEvent) -> Option<String> {
    match event {
        WindowEvent::Session(change) => Some(format!("{change:?}")),
        WindowEvent::Suspend => Some("Suspend".to_owned()),
        WindowEvent::Resume => Some("Resume".to_owned()),
        WindowEvent::EndSession => Some("EndSession".to_owned()),
        WindowEvent::Close => Some("Close".to_owned()),
        WindowEvent::Ended { failure: None } => Some("Ended".to_owned()),
        WindowEvent::Ended { failure: Some(why) } => Some(format!("Failed: {why}")),
        WindowEvent::TrayMenuOpening => Some("TrayMenuOpening".to_owned()),
        WindowEvent::TrayMenuFailed(why) => Some(format!("TrayMenuFailed: {why}")),
        WindowEvent::TrayChosen(command) => Some(format!("TrayChosen({command})")),
        WindowEvent::TrayShown => Some("TrayShown".to_owned()),
        WindowEvent::TrayRestarted => Some("TrayRestarted".to_owned()),
        WindowEvent::EarlierWatchdogDone => Some("EarlierWatchdogDone".to_owned()),
        WindowEvent::ScreensChanged => Some("ScreensChanged".to_owned()),
        // A runner has no taskbar; a desktop has one.
        WindowEvent::TrayUnshown(_)
        | WindowEvent::SessionRead(_)
        | WindowEvent::SessionUnwatched(_)
        | WindowEvent::Display(_)
        | WindowEvent::DisplayUnwatched(_)
        | WindowEvent::Other(_) => None,
    }
}

/// The next `count` followed events, in order.
pub(crate) fn next_followed(received: &mpsc::Receiver<WindowEvent>, count: usize) -> Vec<String> {
    let deadline = Instant::now() + ARRIVAL;
    let mut seen = Vec::new();
    while seen.len() < count {
        let left = deadline.saturating_duration_since(Instant::now());
        match received.recv_timeout(left) {
            Ok(event) => seen.extend(followed(&event)),
            Err(err) => panic!("after {seen:?}: {err}"),
        }
    }
    seen
}

fn session_code(code: u32) -> WPARAM {
    usize::try_from(code).unwrap()
}

#[test]
fn notices_reach_the_handler_in_order_and_quit_ends_the_thread() {
    let (thread, received) = started();
    let remote = thread.remote();
    let posts = [
        (WM_WTSSESSION_CHANGE, session_code(WTS_SESSION_LOCK)),
        // Not followed: it comes to nothing.
        (WM_WTSSESSION_CHANGE, session_code(WTS_SESSION_LOGON)),
        (WM_WTSSESSION_CHANGE, session_code(WTS_CONSOLE_DISCONNECT)),
        (WM_WTSSESSION_CHANGE, session_code(WTS_REMOTE_CONNECT)),
        (WM_WTSSESSION_CHANGE, session_code(WTS_SESSION_UNLOCK)),
        (WM_POWERBROADCAST, session_code(PBT_APMSUSPEND)),
        (WM_POWERBROADCAST, session_code(PBT_APMRESUMEAUTOMATIC)),
        (WM_POWERBROADCAST, session_code(PBT_APMRESUMESUSPEND)),
        // A logoff that was called off: nothing ends.
        (WM_ENDSESSION, 0),
        (WM_ENDSESSION, 1),
        (WM_CLOSE, 0),
        // A close leaves the window: it still hears notices.
        (WM_WTSSESSION_CHANGE, session_code(WTS_SESSION_LOCK)),
    ];
    for (message, wparam) in posts {
        remote.post(message, wparam, 0).unwrap();
    }
    remote.earlier_watchdog_done().unwrap();
    assert_eq!(
        next_followed(&received, 11),
        [
            "Lock",
            "Disconnect",
            "Connect",
            "Unlock",
            "Suspend",
            "Resume",
            "Resume",
            "EndSession",
            "Close",
            "Lock",
            "EarlierWatchdogDone"
        ]
    );
    let quitting = Instant::now();
    thread.quit_and_join(JOIN).unwrap();
    assert!(quitting.elapsed() < JOIN, "{:?}", quitting.elapsed());
    assert_eq!(next_followed(&received, 1), ["Ended"]);
    // Nothing comes after the last event.
    assert!(received.recv_timeout(Duration::from_millis(100)).is_err());
}

#[test]
fn notices_the_program_does_not_follow_are_reported_as_wakes() {
    let (thread, received) = started();
    let remote = thread.remote();
    remote
        .post(WM_WTSSESSION_CHANGE, session_code(WTS_SESSION_LOGON), 0)
        .unwrap();
    // The power source changing (PBT_APMPOWERSTATUSCHANGE).
    remote.post(WM_POWERBROADCAST, 0xa, 0).unwrap();
    // Each is reported, in whichever order: Windows may send a power
    // notice of its own meanwhile.
    // A logoff that was called off.
    remote.post(WM_ENDSESSION, 0, 0).unwrap();
    let mut unseen = vec![WM_WTSSESSION_CHANGE, WM_POWERBROADCAST, WM_ENDSESSION];
    while !unseen.is_empty() {
        let message = first(&received, |event| match event {
            WindowEvent::Other(message) if unseen.contains(&message) => Some(message),
            _ => None,
        });
        unseen.retain(|&left| left != message);
    }
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
fn once_the_thread_ended_nothing_posts_to_its_window() {
    let (thread, _received) = started();
    let remote = thread.remote();
    thread.quit_and_join(JOIN).unwrap();
    let err = remote.quit().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotConnected);
}

#[test]
fn a_panicking_handler_ends_the_thread_and_says_why() {
    let (events, received) = mpsc::channel();
    let thread = MessageThread::spawn(
        move |event| {
            if matches!(event, WindowEvent::Close) {
                panic!("on close");
            }
            let _ = events.send(event);
        },
        ARRIVAL,
    )
    .unwrap();
    thread.remote().post(WM_CLOSE, 0, 0).unwrap();
    let ended = next_followed(&received, 1);
    assert!(
        ended[0].starts_with("Failed: the message thread panicked: on close"),
        "{ended:?}"
    );
    // The thread destroyed its window on the way out and ended, and its
    // join says why.
    let joined = thread.quit_and_join(JOIN);
    assert!(
        matches!(&joined, Err(JoinError::Failed(why)) if why.contains("on close")),
        "{joined:?}"
    );
}

/// The first event `pick` takes, within the arrival bound.
fn first<T>(
    received: &mpsc::Receiver<WindowEvent>,
    mut pick: impl FnMut(WindowEvent) -> Option<T>,
) -> T {
    let deadline = Instant::now() + ARRIVAL;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = received.recv_timeout(left).unwrap();
        if let Some(picked) = pick(event) {
            return picked;
        }
    }
}

#[test]
fn the_retry_timer_registers_again_and_other_timers_are_reported() {
    let (thread, received) = started();
    // Whatever Windows says on registering, the start has said it by now.
    let remote = thread.remote();
    // A timer that is neither the session's nor the tray's.
    remote.post(WM_TIMER, 99, 0).unwrap();
    remote.post(WM_TIMER, RETRY_TIMER, 0).unwrap();
    // The other timer is only a wake; the retry timer registers again and
    // says so, whether or not Windows lets it.
    let mut after_other = false;
    let what = first(&received, |event| match event {
        WindowEvent::Other(WM_TIMER) => {
            after_other = true;
            None
        }
        WindowEvent::SessionRead(_) | WindowEvent::SessionUnwatched(_) if after_other => {
            Some("registered")
        }
        _ => None,
    });
    assert_eq!(what, "registered");
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[allow(unsafe_code)]
fn display_notices_reach_the_handler() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_NORMAL, SendMessageTimeoutW};

    // Static: should a send time out while the thread still reads one, it
    // stays valid.
    static OFF: Setting = Setting {
        guid: GUID_SESSION_DISPLAY_STATUS,
        length: 4,
        data: [0; 4],
    };
    static ON: Setting = Setting {
        guid: GUID_SESSION_DISPLAY_STATUS,
        length: 4,
        data: [1, 0, 0, 0],
    };
    let (thread, received) = started();
    let power_setting = usize::try_from(PBT_POWERSETTINGCHANGE).unwrap();
    let Some(Window(hwnd)) = *thread.remote.0.window.lock().unwrap() else {
        panic!("no window");
    };
    // Off, on, off: an order Windows' own notice of the display's state
    // cannot make up on its own.
    for setting in [&OFF, &ON, &OFF] {
        let mut answer = 0;
        // SAFETY: `hwnd` is the running thread's window. A notice carrying
        // a pointer can only be sent, not posted; the call returns once the
        // window procedure handled it, or at the timeout, and `setting`
        // lives for ever.
        let sent = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_POWERBROADCAST,
                power_setting,
                std::ptr::from_ref(setting) as LPARAM,
                SMTO_NORMAL,
                10_000,
                &mut answer,
            )
        };
        assert_ne!(sent, 0, "{}", io::Error::last_os_error());
    }
    // Each send returned after its handler ran: the events are queued.
    let mut expected = [false, true, false].into_iter().peekable();
    for event in received.try_iter() {
        if let WindowEvent::Display(on) = event
            && expected.peek() == Some(&on)
        {
            expected.next();
        }
    }
    assert_eq!(
        expected.next(),
        None,
        "the notices did not all arrive in order"
    );
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
fn the_join_gives_up_at_its_deadline() {
    let (events, received) = mpsc::channel();
    let thread = MessageThread::spawn(
        move |event| {
            if matches!(event, WindowEvent::EndSession) {
                // A handler stuck far longer than the join waits.
                thread::sleep(Duration::from_secs(3));
            }
            let _ = events.send(event);
        },
        ARRIVAL,
    )
    .unwrap();
    thread.remote().post(WM_ENDSESSION, 1, 0).unwrap();
    // Let the handler start on it.
    thread::sleep(Duration::from_millis(100));
    let joining = Instant::now();
    let joined = thread.quit_and_join(Duration::from_millis(200));
    assert!(matches!(joined, Err(JoinError::TimedOut)), "{joined:?}");
    assert!(
        joining.elapsed() < Duration::from_secs(2),
        "{:?}",
        joining.elapsed()
    );
    // The thread still ends once its handler is done.
    assert_eq!(next_followed(&received, 2), ["EndSession", "Ended"]);
}

#[test]
fn session_notices_map_to_changes() {
    let cases = [
        (WTS_SESSION_LOCK, Some(SessionChange::Lock)),
        (WTS_SESSION_UNLOCK, Some(SessionChange::Unlock)),
        (WTS_CONSOLE_CONNECT, Some(SessionChange::Connect)),
        (WTS_REMOTE_CONNECT, Some(SessionChange::Connect)),
        (WTS_CONSOLE_DISCONNECT, Some(SessionChange::Disconnect)),
        (WTS_REMOTE_DISCONNECT, Some(SessionChange::Disconnect)),
        (WTS_SESSION_LOGON, None),
        (u32::try_from(WTSSessionInfoEx).unwrap(), None),
    ];
    for (code, change) in cases {
        assert_eq!(
            SessionChange::from_code(session_code(code)),
            change,
            "{code}"
        );
    }
    assert_eq!(SessionChange::from_code(usize::MAX), None);
}

/// A `POWERBROADCAST_SETTING` with four bytes of data, laid out as
/// Windows sends it: the data follows the length directly, with no padding
/// in between.
#[repr(C)]
struct Setting {
    guid: windows_sys::core::GUID,
    length: u32,
    data: [u8; 4],
}

impl Setting {
    fn new(guid: windows_sys::core::GUID, length: u32, value: u32) -> Setting {
        Setting {
            guid,
            length,
            data: value.to_le_bytes(),
        }
    }

    fn read(&self) -> Option<bool> {
        display_setting(std::ptr::from_ref(self) as LPARAM)
    }
}

#[test]
fn the_display_setting_says_on_or_off() {
    // The fixture's data sits where the notice's does.
    assert_eq!(
        std::mem::offset_of!(Setting, data),
        std::mem::offset_of!(POWERBROADCAST_SETTING, Data)
    );
    let display = GUID_SESSION_DISPLAY_STATUS;
    assert_eq!(Setting::new(display, 4, 0).read(), Some(false));
    assert_eq!(Setting::new(display, 4, 1).read(), Some(true));
    // Dimmed is on.
    assert_eq!(Setting::new(display, 4, 2).read(), Some(true));
    // Too short, or another setting: nothing.
    assert_eq!(Setting::new(display, 1, 0).read(), None);
    let mut other = display;
    other.data1 ^= 1;
    assert_eq!(Setting::new(other, 4, 0).read(), None);
    assert_eq!(display_setting(0), None);
}

#[test]
fn content_on_a_gone_window_is_not_kept() {
    let (thread, _received) = started();
    let remote = thread.remote();
    // Content the window never took before it went: dropped with it.
    remote.0.tray.fill_on_its_way(content("never taken"));
    thread.quit_and_join(ARRIVAL).unwrap();
    assert!(!remote.0.tray.waiting());
    for _ in 0..2 {
        let err = remote.show_tray(content("gone")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotConnected);
    }
}

#[test]
fn content_given_while_a_refresh_is_on_its_way_only_replaces_it() {
    let (thread, _received) = started();
    let remote = thread.remote();
    thread.quit_and_join(ARRIVAL).unwrap();
    // Content waiting in the slot means a refresh is on its way: the next
    // only replaces it and posts nothing, which here, to a window that is
    // gone, would fail. (The window's end empties the slot; it is filled
    // again here to show that no post is made.)
    remote.0.tray.fill(content("waiting"));
    remote.show_tray(content("latest")).unwrap();
    let kept = remote.0.tray.take().map(|c| c.title);
    assert_eq!(kept.as_deref(), Some("latest"));
}

#[test]
fn content_a_refused_post_left_waiting_is_taken_after_the_next_message() {
    let (thread, _received) = started();
    let remote = thread.remote();
    // Content in the slots and no post on its way, as a full queue leaves
    // them; any other message wakes the thread.
    remote.0.tray.fill(content("left waiting"));
    remote.on_screen().slot.fill(None);
    remote.post(WM_NULL, 0, 0).unwrap();
    let deadline = Instant::now() + ARRIVAL;
    while remote.0.tray.waiting() || remote.on_screen().slot.waiting() {
        assert!(Instant::now() < deadline, "taken within {ARRIVAL:?}");
        thread::sleep(Duration::from_millis(20));
    }
    thread.quit_and_join(JOIN).unwrap();
}
