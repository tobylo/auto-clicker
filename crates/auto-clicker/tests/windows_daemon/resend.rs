//! Releases Windows blocked, sent again by the watchdog (WN06b) and by the
//! daemon while it lives (WN06d).

use super::*;

/// What the watchdog logs when its first try left releases owed.
const STAYS: &str = "maybe not delivered; sending them again";
/// What it logs once it delivered them.
const DELIVERED_LATER: &str = "releases left are delivered";
/// How long a watchdog may take to deliver once the release can arrive:
/// an event, then a pass.
const DELIVERED: Duration = Duration::from_secs(5);

/// What the daemon logs once a run's release may not have arrived.
const MISSED: &str = "could not be counted delivered";
/// What the daemon's pass logs once it delivered what was owed.
const SENT_AGAIN: &str = "the releases owed were sent again and delivered";
/// What a daemon whose watchdog ended logs when it stays to send.
const OUTLIVES: &str = "are sent again before the daemon exits";
/// What it logs once it delivered them.
const DELIVERED_AFTER: &str = "the releases owed when the watchdog ended are delivered";

/// Waits until the watchdog's log in `home` says `what`, at most `within`.
fn watchdog_said(home: &Home, what: &str, within: Duration) {
    said_in(|| home.watchdog_log(), what, within);
}

/// Waits until the daemon's log in `home` says `what`, at most `within`.
fn daemon_said(home: &Home, what: &str, within: Duration) {
    said_in(|| home.log(), what, within);
}

/// Waits until the log `log` reads says `what`, at most `within`.
fn said_in(log: impl Fn() -> String, what: &str, within: Duration) {
    let deadline = Instant::now() + within;
    while !log().contains(what) {
        assert!(Instant::now() < deadline, "not said {what:?}: {}", log());
        sleep(Duration::from_millis(20));
    }
}

/// Locks the session once the window the release is to reach is in front:
/// the window, and how many key-ups of F13 it had seen.
fn locked_in_front() -> (desktop::Front, u32) {
    let front = in_front(false);
    let ups = desktop::Front::key_ups(VK_F13);
    desktop::lock().unwrap();
    wait_for("the lock", || {
        (!auto_clicker_backend_windows::foreground_takes_input()).then_some(())
    });
    (front, ups)
}

/// Waits, at most three minutes, for the session to be unlocked by hand,
/// with `front` in front again; when it was.
fn unlocked(front: &desktop::Front) -> Instant {
    println!("locked: unlock the session through the QEMU monitor");
    let deadline = Instant::now() + Duration::from_secs(180);
    while !auto_clicker_backend_windows::foreground_takes_input() {
        assert!(Instant::now() < deadline, "not unlocked within 3 minutes");
        sleep(Duration::from_millis(50));
    }
    let unlocked = Instant::now();
    assert!(
        front.in_front(),
        "the test's window is not in front after the unlock"
    );
    unlocked
}

/// Starts an unelevated daemon of `home`'s, as `what`, and its hold of F13
/// from the tray.
fn holding_unelevated(home: &Home, what: &str) -> (Unelevated, desktop::Process) {
    home.config(HOLD_F13);
    let (daemon, pid) = Unelevated::start(home, what);
    let icon = promoted_icon(pid);
    choose(icon, None, label("Start clicking"));
    wait_for("the hold", || desktop::is_down(VK_F13).then_some(()));
    (daemon, pid)
}

/// Kills `daemon`'s daemon while the test's elevated window is in front,
/// as Task Manager would, and checks its watchdog stays to send the
/// release again; the window, still in front.
fn killed_behind_an_elevated_window(home: &Home, daemon: &Unelevated) -> desktop::Front {
    let front = in_front(false);
    assert!(kill(daemon.daemon.unwrap(), false).success());
    watchdog_said(home, STAYS, END);
    // Nothing can deliver it while the elevated window is in front.
    sleep(Duration::from_secs(1));
    assert!(alive(daemon.watchdog.unwrap()), "{}", home.watchdog_log());
    assert!(!home.watchdog_log().contains(DELIVERED_LATER));
    front
}

#[test]
#[ignore = "must run elevated, in the desktop: the WN01 VM through `vm run --elevated`"]
fn a_release_an_elevated_window_blocked_is_sent_again_once_it_leaves() {
    if !auto_clicker_backend_windows::is_elevated().unwrap() {
        println!("not elevated: run this test alone through `vm run --elevated`");
        return;
    }
    let home = Home::new("elevated-again");
    let (daemon, _) = holding_unelevated(&home, "again");
    let front = killed_behind_an_elevated_window(&home, &daemon);
    let leaving = Instant::now();
    drop(front);
    watchdog_said(&home, DELIVERED_LATER, DELIVERED);
    println!("delivered {:?} after the window left", leaving.elapsed());
    assert!(!desktop::is_down(VK_F13));
    wait_for_end(daemon.watchdog.unwrap(), END);
    assert!(!alive(daemon.watchdog.unwrap()), "{}", home.watchdog_log());
    drop(daemon);
}

/// What a daemon's tray says while an earlier watchdog still sends.
fn earlier_said(text: &str) -> bool {
    text.contains("an earlier Auto Clicker is still letting go of held keys")
        || text.contains("ett tidigare Auto Clicker släpper fortfarande nedtryckta tangenter")
}

#[test]
#[ignore = "must run elevated, in the desktop: the WN01 VM through `vm run --elevated`"]
fn a_new_start_refuses_starts_while_an_earlier_watchdog_still_sends() {
    if !auto_clicker_backend_windows::is_elevated().unwrap() {
        println!("not elevated: run this test alone through `vm run --elevated`");
        return;
    }
    let home = Home::new("earlier");
    let (daemon, _) = holding_unelevated(&home, "earlier");
    let front = killed_behind_an_elevated_window(&home, &daemon);
    // A new start meanwhile, as a sign-in or the user's would be.
    let later = Home::new("later");
    later.config(HOLD_F13);
    let (second, pid) = Unelevated::start(&later, "later");
    let icon = promoted_icon(pid);
    println!("{}", popup_once(pid, icon, earlier_said));
    drop(front);
    watchdog_said(&home, DELIVERED_LATER, DELIVERED);
    wait_for_end(daemon.watchdog.unwrap(), END);
    // The earlier watchdog let go of its mutex: the new daemon allows starts.
    wait_for("the new daemon to hear it", || {
        later.log().contains("EarlierWatchdogDone").then_some(())
    });
    popup_once(pid, icon, |text| !earlier_said(text));
    // The earlier release arrived, so the hold below is the new daemon's.
    assert!(!desktop::is_down(VK_F13));
    choose(icon, None, label("Start clicking"));
    wait_for("the new hold", || desktop::is_down(VK_F13).then_some(()));
    drop(second);
    drop(daemon);
    // The new daemon's watchdog released the hold when it was killed.
    wait_for("F13 up", || (!desktop::is_down(VK_F13)).then_some(()));
}

#[test]
#[ignore = "locks the session and waits for it to be unlocked by hand: run alone in the WN01 VM through `vm run`"]
fn a_release_the_lock_screen_blocked_is_sent_again_after_unlock() {
    if std::env::var_os("AUTO_CLICKER_TEST_UNLOCK").is_none() {
        println!("AUTO_CLICKER_TEST_UNLOCK is not set: nobody would unlock");
        return;
    }
    let (home, mut daemon) = holding("lock-again", HOLD_F13, VK_F13);
    // The release is to reach this window: in front again after unlock.
    let (front, ups) = locked_in_front();
    // The lock stops the hold; its release cannot reach the lock screen's
    // desktop, so it stays owed, and the daemon's watchdog sends it.
    sleep(Duration::from_secs(1));
    assert!(kill(daemon.id(), false).success());
    watchdog_said(&home, STAYS, END);
    assert_eq!(desktop::Front::key_ups(VK_F13), ups, "a release arrived");
    let unlocked = unlocked(&front);
    watchdog_said(&home, DELIVERED_LATER, DELIVERED);
    println!("delivered {:?} after the unlock", unlocked.elapsed());
    wait_for("the release in the window", || {
        (desktop::Front::key_ups(VK_F13) > ups).then_some(())
    });
    assert_eq!(ended(&mut daemon.watchdog, END).code(), Some(1));
    drop(front);
}

#[test]
#[ignore = "must run elevated, in the desktop: the WN01 VM through `vm run --elevated`"]
fn a_release_an_elevated_window_blocked_is_sent_again_by_the_daemon_once_it_leaves() {
    if !auto_clicker_backend_windows::is_elevated().unwrap() {
        println!("not elevated: run this test alone through `vm run --elevated`");
        return;
    }
    let home = Home::new("daemon-again");
    let (daemon, _) = holding_unelevated(&home, "daemon-again");
    let front = in_front(false);
    // The hotkey still reaches the daemon; its release cannot reach the
    // elevated window, so the daemon owes it.
    combination(F6);
    daemon_said(&home, MISSED, END);
    sleep(Duration::from_secs(1));
    assert!(front.in_front());
    assert!(!home.log().contains(SENT_AGAIN), "{}", home.log());
    let leaving = Instant::now();
    drop(front);
    daemon_said(&home, SENT_AGAIN, DELIVERED);
    println!("delivered {:?} after the window left", leaving.elapsed());
    assert!(!desktop::is_down(VK_F13));
    // The daemon sent it, alive: its watchdog sent nothing.
    assert!(alive(daemon.daemon.unwrap()), "{}", home.log());
    assert!(
        !home.watchdog_log().contains("released"),
        "{}",
        home.watchdog_log()
    );
    drop(daemon);
}

#[test]
#[ignore = "must run elevated, in the desktop: the WN01 VM through `vm run --elevated`"]
fn killing_the_watchdog_behind_an_elevated_window_releases_once_it_leaves_and_new_starts_wait() {
    if !auto_clicker_backend_windows::is_elevated().unwrap() {
        println!("not elevated: run this test alone through `vm run --elevated`");
        return;
    }
    let home = Home::new("watchdog-killed");
    // Dropped last: once the watchdog is killed, nothing else would let F13
    // go should the test fail before the daemon sends it.
    let _lets_go = LetsF13Go;
    let (daemon, _) = holding_unelevated(&home, "watchdog-killed");
    let pid = daemon.daemon.unwrap();
    // Ended from the elevated window in front, as from Task Manager.
    let front = in_front(false);
    assert!(kill(daemon.watchdog.unwrap(), false).success());
    daemon_said(&home, OUTLIVES, END);
    sleep(Duration::from_secs(1));
    assert!(front.in_front(), "the elevated window lost the front");
    assert!(alive(pid), "{}", home.log());
    assert!(!home.log().contains(DELIVERED_AFTER), "{}", home.log());
    // A new start meanwhile refuses starts: the dying daemon holds the
    // watchdogs' mutex, taken before it let go of its name.
    let later = Home::new("after-killed");
    later.config(HOLD_F13);
    let (second, second_pid) = Unelevated::start(&later, "after-killed");
    let icon = promoted_icon(second_pid);
    println!("{}", popup_once(second_pid, icon, earlier_said));
    drop(front);
    // Closing the elevated window may leave no window in front, as the
    // daemon's box may not take the front: nothing could take the release
    // then. The user clicks a window of theirs; here, the desktop's.
    let clicking = Instant::now();
    desktop::click(desktop::Point { x: 100, y: 600 }, desktop::Button::Left).unwrap();
    daemon_said(&home, DELIVERED_AFTER, DELIVERED);
    println!(
        "delivered {:?} after the desktop was clicked",
        clicking.elapsed()
    );
    assert!(!desktop::is_down(VK_F13));
    // Its box closed and nothing owed, the daemon exits, and the new one
    // allows starts.
    close_message_box(pid, || alive(pid));
    wait_for_end(pid, END);
    assert!(!alive(pid));
    wait_for("the new daemon to hear it", || {
        later.log().contains("EarlierWatchdogDone").then_some(())
    });
    popup_once(second_pid, icon, |text| !earlier_said(text));
    drop(second);
    drop(daemon);
}

#[test]
#[ignore = "locks the session and waits for it to be unlocked by hand: run alone in the WN01 VM through `vm run`"]
fn a_release_the_daemon_owes_from_the_lock_screen_is_delivered_after_unlock() {
    if std::env::var_os("AUTO_CLICKER_TEST_UNLOCK").is_none() {
        println!("AUTO_CLICKER_TEST_UNLOCK is not set: nobody would unlock");
        return;
    }
    let (home, daemon) = holding("lock-daemon", HOLD_F13, VK_F13);
    let (front, ups) = locked_in_front();
    // The lock stops the hold; its release cannot reach the lock screen's
    // desktop, so the daemon owes it. The unlock may come before this is
    // read, and the pass then delivers at once: what the window saw is
    // not asked here.
    daemon_said(&home, MISSED, END);
    let unlocked = unlocked(&front);
    daemon_said(&home, SENT_AGAIN, DELIVERED);
    println!("delivered {:?} after the unlock", unlocked.elapsed());
    wait_for("the release in the window", || {
        (desktop::Front::key_ups(VK_F13) > ups).then_some(())
    });
    assert!(alive(daemon.id()), "{}", home.log());
    assert!(
        !home.watchdog_log().contains("released"),
        "{}",
        home.watchdog_log()
    );
    drop(front);
}

/// Sends F13 up when dropped, if it still reads down.
struct LetsF13Go;

impl Drop for LetsF13Go {
    fn drop(&mut self) {
        // F13's set-1 scan code.
        if desktop::is_down(VK_F13) {
            let _ = desktop::key(0x64, false, false);
        }
    }
}
