//! The settings window: saves are checked, written and taken into use by
//! the controller, which shows the window what it shows.

use std::fs;
use std::path::PathBuf;

use super::*;
use crate::config::{CountDraft, Draft, Field, IntervalDraft, ModeName, Reason, RouteName, Stale};
use crate::input::Button;
use crate::message::Failure;
use crate::window::{Ask, Confirm, Outcome, Request, WindowView};

/// A settings window as the controller sees it: the other ends of a link.
pub(super) struct Window {
    pub(super) requests: mpsc::Sender<Request>,
    pub(super) view: watch::Receiver<Option<WindowView>>,
    next_id: u64,
}

impl Window {
    pub(super) fn open(opener: &WindowOpener) -> Window {
        let (requests, receiver) = mpsc::channel(4);
        let (sender, view) = watch::channel(None);
        opener
            .send(WindowLink {
                requests: receiver,
                view: sender,
            })
            .unwrap();
        Window {
            requests,
            view,
            next_id: 0,
        }
    }

    pub(super) fn view(&self) -> WindowView {
        self.view.borrow().clone().expect("a view")
    }

    /// Asks `ask` and returns the answer the view shows for it.
    pub(super) async fn ask(&mut self, d: &Daemon, ask: Ask) -> Outcome {
        let id = self.send(d, ask).await;
        self.answer_to(id).expect("an answer")
    }

    /// Asks `ask`, lets the controller handle it, and returns its number.
    pub(super) async fn send(&mut self, d: &Daemon, ask: Ask) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.requests.send(Request { id, ask }).await.unwrap();
        d.settle().await;
        id
    }

    /// The answer to request `id`, once the view holds it.
    pub(super) fn answer_to(&self, id: u64) -> Option<Outcome> {
        self.view()
            .answer
            .filter(|answer| answer.id == id)
            .map(|answer| answer.outcome)
    }

    pub(super) async fn save(&mut self, d: &Daemon, settings: Draft) -> Outcome {
        self.ask(d, save(settings, Agreed::default())).await
    }

    /// Whether the controller ended this window's session.
    pub(super) fn ended(&self) -> bool {
        self.view.has_changed().is_err()
    }
}

/// What the user agreed to in a save.
#[derive(Default)]
pub(super) struct Agreed {
    replace: bool,
    without_modifier: Vec<Action>,
}

pub(super) fn save(settings: Draft, agreed: Agreed) -> Ask {
    Ask::Save {
        settings,
        replace: agreed.replace,
        without_modifier: agreed.without_modifier,
    }
}

pub(super) const REPLACE: Agreed = Agreed {
    replace: true,
    without_modifier: Vec::new(),
};

/// Agreement to these actions' hotkeys without a modifier.
fn plain_keys(actions: &[Action]) -> Agreed {
    Agreed {
        replace: false,
        without_modifier: actions.to_vec(),
    }
}

/// A controller with a config file and a settings window open.
pub(super) struct Setup {
    pub(super) d: Daemon,
    pub(super) window: Window,
    pub(super) opener: WindowOpener,
    pub(super) path: PathBuf,
    _dir: TempDir,
}

/// A daemon that read `text` as its config file (none when `None`), with a
/// window open on it.
pub(super) async fn setup_with(text: Option<&str>, shared: Shared) -> Setup {
    let dir = TempDir::new();
    let path = dir.path().join("config.toml");
    if let Some(text) = text {
        fs::write(&path, text).unwrap();
    }
    let loaded = Config::load(&path);
    let mut opener = None;
    let d = daemon_prepared(loaded.config, shared, true, |controller| {
        controller.keep_config_file(loaded.file);
        opener = Some(controller.window_opener());
    })
    .await;
    let opener = opener.unwrap();
    let window = Window::open(&opener);
    d.settle().await;
    Setup {
        d,
        window,
        opener,
        path,
        _dir: dir,
    }
}

pub(super) async fn setup() -> Setup {
    setup_with(None, Shared::default()).await
}

pub(super) fn draft(change: impl FnOnce(&mut Draft)) -> Draft {
    let mut draft = Draft::from(&Config::default());
    change(&mut draft);
    draft
}

fn hold_right(d: &mut Draft) {
    d.clicker.mode = ModeName::HoldButton;
    d.clicker.button = crate::config::ButtonName::Right;
}

pub(super) fn on_the_file(path: &PathBuf) -> Option<Config> {
    Config::parse(&fs::read_to_string(path).ok()?).ok()
}

fn refused_at(outcome: Outcome) -> Field {
    match outcome {
        Outcome::Refused(refusal) => refusal.field,
        other => panic!("not refused: {other:?}"),
    }
}

/// Bindings away from the defaults, F9 to F11.
pub(super) fn moved(d: &mut Draft) {
    d.hotkeys.toggle_clicking = "Ctrl+F9".to_owned();
    d.hotkeys.toggle_recording = "Ctrl+F10".to_owned();
    d.hotkeys.toggle_playback = "Ctrl+F11".to_owned();
}

pub(super) fn moved_bindings() -> Bindings {
    draft(moved).to_config().unwrap().hotkeys
}

// ---------------------------------------------------------------------------
// The view

#[tokio::test(start_paused = true)]
async fn the_window_is_shown_the_routes_the_daemon_picked() {
    local(async {
        let shared = Shared::default();
        shared.with(|r| r.desktop_reader = true);
        let s = setup_with(None, shared).await;
        let routes = s.window.view().routes;
        assert_eq!(routes.hotkeys, Route::Portal);
        assert_eq!(routes, s.d.view().routes);
        // What the config says stays beside it: auto, not what auto picked.
        assert_eq!(s.window.view().running.hotkeys, RouteName::Auto);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_opened_window_is_shown_the_settings_and_what_goes_on() {
    local(async {
        let s = setup().await;
        let view = s.window.view();
        assert_eq!(view.settings, Draft::from(&Config::default()));
        assert_eq!(view.running, Draft::from(&Config::default()).input);
        assert_eq!(view.routes, s.d.view().routes);
        assert_eq!(view.activity, Activity::Idle);
        assert_eq!(view.hotkeys.toggle_clicking, s.d.view().hotkey);
        assert_eq!(view.no_recording, s.d.view().no_recording);
        assert_eq!(view.answer, None);
        s.d.start_by_hotkey().await;
        assert_eq!(s.window.view().activity, Activity::Clicking);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_new_window_ends_the_session_of_the_one_before() {
    local(async {
        let s = setup().await;
        let second = Window::open(&s.opener);
        s.d.settle().await;
        assert!(s.window.ended());
        assert!(!second.ended());
        assert_eq!(second.view().activity, Activity::Idle);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_window_that_keeps_asking_holds_up_neither_a_run_nor_a_stop() {
    local(async {
        let s = setup().await;
        s.d.start_by_hotkey().await;
        let requests = s.window.requests.clone();
        let flood = tokio::task::spawn_local(async move {
            for id in 0.. {
                let ask = save(draft(hold_right), Agreed::default());
                if requests.send(Request { id, ask }).await.is_err() {
                    return;
                }
            }
        });
        for _ in 0..10 {
            tokio::time::advance(Duration::from_millis(100)).await;
            s.d.settle().await;
        }
        let clicks =
            s.d.shared
                .calls()
                .iter()
                .filter(|call| **call == LEFT_DOWN)
                .count();
        assert!(clicks >= 5, "{clicks} clicks in a second");
        s.d.press_hotkey().await;
        assert_eq!(s.d.activity(), Activity::Idle);
        flood.abort();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_save_queued_by_a_window_that_closed_is_handled_before_a_new_window() {
    local(async {
        let s = setup().await;
        let Window { requests, .. } = s.window;
        let ask = save(draft(hold_right), Agreed::default());
        requests.send(Request { id: 1, ask }).await.unwrap();
        drop(requests);
        // A new window comes before the controller looked at the old one.
        let second = Window::open(&s.opener);
        s.d.settle().await;
        assert_eq!(on_the_file(&s.path), draft(hold_right).to_config().ok());
        assert!(!second.ended());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_window_that_closes_its_side_is_let_go_and_quit_lets_go_of_any() {
    local(async {
        let s = setup().await;
        let Window { requests, view, .. } = s.window;
        drop(requests);
        s.d.settle().await;
        assert!(view.has_changed().is_err());
        let other = Window::open(&s.opener);
        s.d.settle().await;
        s.d.send(Message::Quit).await;
        assert!(other.ended());
    })
    .await;
}

// ---------------------------------------------------------------------------
// Saving

#[tokio::test(start_paused = true)]
async fn a_save_is_written_shown_and_used_from_the_next_start() {
    local(async {
        let mut s = setup().await;
        let wanted = draft(hold_right);
        assert_eq!(s.window.save(&s.d, wanted.clone()).await, Outcome::Saved);
        assert_eq!(on_the_file(&s.path), wanted.to_config().ok());
        assert_eq!(s.window.view().settings, wanted);
        assert_eq!(s.d.view().settings.button, Button::Right);
        s.d.start_by_hotkey().await;
        assert_eq!(
            s.d.shared.calls(),
            [Call::Button(Button::Right, PressState::Down)]
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_save_waits_until_nothing_goes_on() {
    local(async {
        let shared = Shared::default();
        let mut s = setup_with(
            Some("version = 1\n[clicker]\nmode = \"hold_button\"\n"),
            shared,
        )
        .await;
        s.d.start_by_hotkey().await;
        assert_eq!(s.window.save(&s.d, draft(hold_right)).await, Outcome::Busy);
        s.d.send(Message::Stop).await;
        s.d.send(Message::Start).await;
        assert!(matches!(s.d.activity(), Activity::StartingIn(_)));
        assert_eq!(s.window.save(&s.d, draft(hold_right)).await, Outcome::Busy);
        s.d.send(Message::Stop).await;
        s.d.send(Message::Record).await;
        assert!(s.d.activity().recording());
        assert_eq!(s.window.save(&s.d, draft(hold_right)).await, Outcome::Busy);
        s.d.send(Message::StopRecording).await;
        assert_eq!(
            fs::read_to_string(&s.path).unwrap(),
            "version = 1\n[clicker]\nmode = \"hold_button\"\n"
        );
        assert_eq!(s.d.shared.calls(), [LEFT_DOWN, LEFT_UP]);
        assert_eq!(s.window.save(&s.d, draft(hold_right)).await, Outcome::Saved);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_invalid_value_is_refused_and_nothing_is_written() {
    local(async {
        let mut s = setup().await;
        let too_fast = draft(|d| d.clicker.interval = IntervalDraft::Ms(9));
        assert_eq!(
            refused_at(s.window.save(&s.d, too_fast).await),
            Field::Interval
        );
        let twice = draft(|d| d.hotkeys.toggle_playback = "Ctrl+Shift+F6".to_owned());
        assert_eq!(
            refused_at(s.window.save(&s.d, twice).await),
            Field::Hotkey(Action::TogglePlayback)
        );
        let never = draft(|d| d.playback.repeat = CountDraft::Times(0));
        assert_eq!(
            refused_at(s.window.save(&s.d, never).await),
            Field::PlaybackRepeat
        );
        assert!(!s.path.exists());
        assert_eq!(s.window.view().settings, Draft::from(&Config::default()));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_refusal_quoting_a_long_value_still_reaches_the_window() {
    local(async {
        let mut s = setup().await;
        let long = draft(|d| d.hotkeys.toggle_clicking = "x".repeat(40_000));
        let refusal = match s.window.save(&s.d, long).await {
            Outcome::Refused(refusal) => refusal,
            other => panic!("{other:?}"),
        };
        assert_eq!(refusal.field, Field::Hotkey(Action::ToggleClicking));
        assert!(refusal.reason.to_string().chars().count() > 40_000);
        // Cut on its way to the window.
        let sent = crate::window::line(&s.window.view()).unwrap();
        let read: WindowView = crate::window::parse(&sent[..sent.len() - 1]).unwrap();
        let reason = read.answer.map(|answer| answer.outcome);
        let Some(Outcome::Refused(refusal)) = reason else {
            panic!("{reason:?}");
        };
        assert_eq!(
            refusal.reason.to_string().chars().count(),
            crate::window::MAX_TEXT + 1
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_file_changed_on_disk_is_replaced_only_once_the_user_agrees() {
    local(async {
        let mut s = setup_with(Some("version = 1\n"), Shared::default()).await;
        fs::write(&s.path, "version = 1\ntray_start_delay = 1\n").unwrap();
        let wanted = draft(hold_right);
        assert_eq!(
            s.window.save(&s.d, wanted.clone()).await,
            Outcome::Confirm(Confirm::Replace(Stale::Changed))
        );
        assert_eq!(
            fs::read_to_string(&s.path).unwrap(),
            "version = 1\ntray_start_delay = 1\n"
        );
        assert_eq!(s.d.view().settings, ClickerSettings::default());
        let outcome = s.window.ask(&s.d, save(wanted.clone(), REPLACE)).await;
        assert_eq!(outcome, Outcome::Saved);
        assert_eq!(on_the_file(&s.path), wanted.to_config().ok());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_file_invalid_at_start_is_replaced_only_once_the_user_agrees_and_its_error_goes() {
    local(async {
        let mut s = setup_with(Some("version = 2\n"), Shared::default()).await;
        assert_eq!(
            s.window.save(&s.d, draft(hold_right)).await,
            Outcome::Confirm(Confirm::Replace(Stale::Unusable))
        );
        assert_eq!(fs::read_to_string(&s.path).unwrap(), "version = 2\n");
        let outcome = s.window.ask(&s.d, save(draft(hold_right), REPLACE)).await;
        assert_eq!(outcome, Outcome::Saved);
        assert_eq!(s.window.view().problems, s.d.view().problems);
        assert!(s.d.problems().is_empty());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn without_a_config_file_a_save_fails_and_says_why() {
    local(async {
        let mut opener = None;
        let d = daemon_prepared(Config::default(), Shared::default(), true, |controller| {
            opener = Some(controller.window_opener());
        })
        .await;
        let mut window = Window::open(&opener.unwrap());
        d.settle().await;
        match window.save(&d, draft(hold_right)).await {
            Outcome::Failed(why) => assert_eq!(why, Failure::NoConfigDirectory),
            other => panic!("{other:?}"),
        }
        assert_eq!(d.view().settings, ClickerSettings::default());
    })
    .await;
}

// ---------------------------------------------------------------------------
// Hotkeys

#[tokio::test(start_paused = true)]
async fn each_new_hotkey_without_a_modifier_needs_the_users_word_once() {
    local(async {
        let mut s = setup().await;
        let plain = draft(|d| {
            d.hotkeys.toggle_recording = "F13".to_owned();
            d.hotkeys.toggle_playback = "F14".to_owned();
        });
        let (recording, playback) = (Action::ToggleRecording, Action::TogglePlayback);
        assert_eq!(
            s.window.save(&s.d, plain.clone()).await,
            Outcome::Confirm(Confirm::WithoutModifier(vec![recording, playback]))
        );
        // Agreeing to one is not agreeing to the other.
        let one = s
            .window
            .ask(&s.d, save(plain.clone(), plain_keys(&[recording])))
            .await;
        assert_eq!(
            one,
            Outcome::Confirm(Confirm::WithoutModifier(vec![playback]))
        );
        assert!(!s.path.exists());
        let both = save(plain.clone(), plain_keys(&[recording, playback]));
        assert_eq!(s.window.ask(&s.d, both).await, Outcome::Saved);
        // Saved already: another change does not ask again.
        let mut more = plain;
        hold_right(&mut more);
        assert_eq!(s.window.save(&s.d, more).await, Outcome::Saved);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn saved_hotkeys_reach_the_reader_at_once_while_idle() {
    local(async {
        let mut s = setup().await;
        assert_eq!(s.window.save(&s.d, draft(moved)).await, Outcome::Saved);
        let started = s.d.shared.with(|r| r.bindings.clone());
        assert_eq!(started, [Bindings::default(), moved_bindings()]);
        assert_eq!(
            s.d.shared.steps(),
            [
                Step::ReaderStarted(Some(0)),
                Step::ReaderDropped(0),
                Step::ReaderStarted(Some(0)),
            ]
        );
        assert_eq!(
            s.d.view().hotkey,
            Hotkey::Bound(moved_bindings().toggle_clicking)
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_save_while_devices_open_again_is_refused() {
    local(async {
        let shared = Shared::default();
        let mut s = setup_with(
            Some("version = 1\n[clicker]\nmode = \"hold_button\"\n"),
            shared,
        )
        .await;
        s.d.start_by_hotkey().await;
        // A failed write loses the devices, which open again, slowly: no
        // reader may start while they do, since it would not know them.
        s.d.shared.with(|r| r.hold_opens = true);
        s.d.shared.log(0).fail_once(LEFT_UP);
        s.d.send(Message::Stop).await;
        assert_eq!(s.d.activity(), Activity::Idle);
        let held = draft(|d| {
            d.clicker.mode = ModeName::HoldButton;
            moved(d);
        });
        assert_eq!(s.window.save(&s.d, held.clone()).await, Outcome::Busy);
        assert_eq!(s.d.shared.with(|r| r.bindings.len()), 1);
        let release = s.d.shared.with(|r| r.open_gate.take()).unwrap();
        release.send(()).unwrap();
        s.d.settle().await;
        assert_eq!(s.window.save(&s.d, held).await, Outcome::Saved);
        assert_eq!(
            s.d.shared.steps(),
            [
                Step::ReaderStarted(Some(0)),
                Step::ReaderDropped(0),
                Step::Opened(Some(1)),
                Step::ReaderStarted(Some(1)),
                Step::ReaderDropped(1),
                Step::ReaderStarted(Some(1)),
            ]
        );
        let started = s.d.shared.with(|r| r.bindings.clone());
        assert_eq!(started.last(), Some(&moved_bindings()));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_save_may_move_the_hotkeys_off_the_key_the_clicker_now_presses() {
    local(async {
        let mut s = setup().await;
        let on_f6 = draft(|d| {
            moved(d);
            d.clicker.mode = ModeName::KeyRepeat;
            d.clicker.key = 64;
        });
        assert_eq!(s.window.save(&s.d, on_f6).await, Outcome::Saved);
        let started = s.d.shared.with(|r| r.bindings.clone());
        assert_eq!(started.last(), Some(&moved_bindings()));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn moving_the_hotkeys_to_the_desktop_still_keeps_them_off_the_clicker_key() {
    local(async {
        let mut s = setup().await;
        let to_portal_on_f6 = draft(|d| {
            d.input.hotkeys = RouteName::Portal;
            d.clicker.mode = ModeName::KeyRepeat;
            d.clicker.key = 64;
        });
        assert!(to_portal_on_f6.to_config().is_ok());
        assert_eq!(
            refused_at(s.window.save(&s.d, to_portal_on_f6).await),
            Field::Hotkey(Action::ToggleClicking)
        );
        assert!(!s.path.exists());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_saved_route_applies_from_the_next_start_only() {
    local(async {
        let mut s = setup().await;
        let portal = draft(|d| d.input.output = RouteName::Portal);
        assert_eq!(s.window.save(&s.d, portal).await, Outcome::Saved);
        let view = s.window.view();
        assert_eq!(view.settings.input.output, RouteName::Portal);
        assert_eq!(view.running, Draft::from(&Config::default()).input);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn where_the_desktop_delivers_hotkeys_they_stay_and_the_rest_saves() {
    local(async {
        let shared = Shared::default();
        shared.with(|r| r.desktop_reader = true);
        let mut s = setup_with(Some("version = 1\n[input]\nhotkeys = \"portal\"\n"), shared).await;
        assert_eq!(
            s.window.view().no_recording,
            Some(NoRecording::DesktopHotkeys)
        );
        let portal = |d: &mut Draft| d.input.hotkeys = RouteName::Portal;
        let rebound = draft(|d| {
            portal(d);
            d.hotkeys.toggle_playback = "Ctrl+F11".to_owned();
        });
        let refusal = match s.window.save(&s.d, rebound).await {
            Outcome::Refused(refusal) => refusal,
            other => panic!("{other:?}"),
        };
        assert_eq!(refusal.field, Field::Hotkey(Action::TogglePlayback));
        assert_eq!(refusal.reason, Reason::DesktopChooses);
        let other = draft(|d| {
            portal(d);
            hold_right(d);
        });
        assert_eq!(s.window.save(&s.d, other).await, Outcome::Saved);
        assert_eq!(s.d.shared.with(|r| r.bindings.len()), 1);
    })
    .await;
}
