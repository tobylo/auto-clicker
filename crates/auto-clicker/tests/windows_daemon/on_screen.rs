//! The on-screen display in the daemon (WN11): a tray start's countdown in
//! the middle of the screen, then the run's badge in its corner, on windows
//! of the daemon's own that exist only while they show.

use super::*;

/// Whether `area` is centred on the primary screen, within a pixel.
fn centred(area: desktop::Area) -> bool {
    let (width, height) = desktop::screen_size();
    let middle = area.centre();
    (middle.x - width / 2).abs() <= 1 && (middle.y - height / 2).abs() <= 1
}

/// Whether `area` is a badge in the primary screen's top-left corner: a
/// square no larger than its buffer's limit, its margins equal.
fn badge(area: desktop::Area) -> bool {
    let side = area.right - area.left;
    side == area.bottom - area.top && (40..=256).contains(&side) && area.left == area.top
}

/// The area of the daemon's display window on the primary screen, if it
/// shows one there; other monitors have windows of their own.
fn shown(pid: desktop::Process) -> Option<desktop::Area> {
    let (width, height) = desktop::screen_size();
    let on_primary = |area: &desktop::Area| {
        area.left >= 0 && area.top >= 0 && area.right <= width && area.bottom <= height
    };
    let windows = desktop::display_windows(pid);
    windows
        .iter()
        .filter_map(|window| window.area())
        .find(on_primary)
}

#[test]
#[ignore = "starts a hold from the tray and reads the display's windows: run in the WN01 VM through `vm run`"]
fn a_tray_start_shows_its_countdown_then_the_badge_and_the_stop_removes_them() {
    let home = Home::new("on-screen");
    home.config(HOLD_F13_LATER);
    let mut daemon = home.start();
    home.running(&mut daemon);
    let pid = daemon.process();
    assert!(desktop::display_windows(pid).is_empty());
    let icon = promoted_icon(pid);
    choose(icon, None, label("Start clicking"));
    let countdown = wait_for("the countdown", || shown(pid).filter(|&a| centred(a)));
    println!("the countdown at {countdown:?}");
    wait_for("the hold", || desktop::is_down(VK_F13).then_some(()));
    let badge = wait_for("the badge", || shown(pid).filter(|&a| badge(a)));
    println!("the badge at {badge:?}");
    choose(icon, None, label("Stop clicking"));
    wait_for("no display window", || {
        desktop::display_windows(pid).is_empty().then_some(())
    });
    ask_to_quit(&daemon);
    assert!(ended(&mut daemon.watchdog, END).success(), "{}", home.log());
}
