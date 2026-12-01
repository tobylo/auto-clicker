//! Saves where the reader registers the new hotkeys beside the old ones
//! before the file is written (Windows: M5 brief decision 9): the save is
//! answered once the reader is, and every way it ends but a write leaves
//! the old set as the only one.

use std::fs;
use std::path::Path;

use super::capture::command;
use super::settings::{
    REPLACE, Setup, Window, draft, moved, moved_bindings, on_the_file, save, setup_with,
};
use super::*;
use crate::config::{Field, ModeName, Reason, Refusal};
use crate::hotkeys::{NotRegistered, Unregistered};
use crate::message::Failure;
use crate::window::{Ask, Outcome};

use super::super::Proposal;
use super::super::rebind::SAVE_TIME;

/// A daemon whose reader rebinds in place, with a config file of its
/// defaults and a window open.
async fn rebinding() -> Setup {
    let shared = Shared::default();
    shared.with(|r| {
        r.registered_triggers = true;
        r.window_captures = true;
    });
    setup_with(Some("version = 1\n"), shared).await
}

/// The save of the moved hotkeys (Ctrl+F9 to Ctrl+F11).
fn moving() -> Ask {
    save(draft(moved), Default::default())
}

/// The proposal the reader is asked as `operation`, of the moved hotkeys.
fn proposed(operation: u64) -> ReaderCommand {
    ReaderCommand::Propose(Some(Proposal {
        operation,
        bindings: moved_bindings(),
    }))
}

const WITHDRAWN: ReaderCommand = ReaderCommand::Propose(None);

fn reserved(operation: u64) -> HotkeyEvent {
    HotkeyEvent::Reserved {
        operation,
        refused: None,
    }
}

/// Whether the reader in use is still the first, never started again.
fn one_reader(s: &Setup) -> bool {
    s.d.shared.steps() == [Step::ReaderStarted(Some(0))]
}

fn default_hotkey(s: &Setup) -> bool {
    s.d.view().hotkey == Hotkey::Bound(Bindings::default().toggle_clicking)
}

/// Whether the file still reads as what it held at the start.
fn untouched(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| text == "version = 1\n")
}

/// Whether nothing was written where nothing can be: no file there.
fn unwritten(path: &Path) -> bool {
    !path.exists()
}

/// Every command the newest reader got since this was last asked, but
/// what it was told to watch, in order.
async fn commands(d: &Daemon) -> Vec<ReaderCommand> {
    let mut told = Vec::new();
    while let Some(next) = command(d).await {
        if !matches!(next, ReaderCommand::Watch(_)) {
            told.push(next);
        }
    }
    told
}

/// Asserts the save asked for its hotkeys beside the old, let go of them
/// again, left the file as `file` says, and left the first reader with the
/// old set.
async fn withdrawn(s: &Setup, file: fn(&Path) -> bool) {
    let left = (
        commands(&s.d).await,
        file(&s.path),
        one_reader(s),
        default_hotkey(s),
    );
    assert_eq!(left, (vec![proposed(1), WITHDRAWN], true, true, true));
}

#[tokio::test(start_paused = true)]
async fn a_save_is_written_only_once_the_reader_holds_its_hotkeys_beside_the_old() {
    local(async {
        let mut s = rebinding().await;
        let id = s.window.send(&s.d, moving()).await;
        // Nothing is written, or answered, before the reader is.
        let asked = (commands(&s.d).await, s.window.answer_to(id));
        assert_eq!(asked, (vec![proposed(1)], None));
        assert!(untouched(&s.path));
        s.d.hotkey(reserved(1)).await;
        assert_eq!(s.window.answer_to(id), Some(Outcome::Saved));
        assert_eq!(on_the_file(&s.path).unwrap().hotkeys, moved_bindings());
        // The reader takes them in place of its own: it is not started
        // again, which would let go of the old set first.
        let taken = (commands(&s.d).await, one_reader(&s), s.d.view().hotkey);
        let bound = Hotkey::Bound(moved_bindings().toggle_clicking);
        let commit = ReaderCommand::Commit(Proposal {
            operation: 1,
            bindings: moved_bindings(),
        });
        assert_eq!(taken, (vec![commit], true, bound));
        // A save that leaves the hotkeys as they are asks nothing of it.
        let mut held = draft(moved);
        held.clicker.mode = ModeName::HoldButton;
        assert_eq!(s.window.save(&s.d, held).await, Outcome::Saved);
        assert_eq!(command(&s.d).await, None);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_combination_the_system_refuses_refuses_the_save_naming_its_field() {
    local(async {
        let mut s = rebinding().await;
        let id = s.window.send(&s.d, moving()).await;
        let taken = Unregistered {
            hotkey: moved_bindings().toggle_recording,
            why: NotRegistered::Taken,
        };
        s.d.hotkey(HotkeyEvent::Reserved {
            operation: 1,
            refused: Some((Action::ToggleRecording, taken.clone())),
        })
        .await;
        let refusal = Refusal::new(
            Field::Hotkey(Action::ToggleRecording),
            Reason::NotRegistered(taken),
        );
        assert_eq!(s.window.answer_to(id), Some(Outcome::Refused(refusal)));
        withdrawn(&s, untouched).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_write_that_fails_lets_go_of_the_new_set() {
    local(async {
        let mut s = rebinding().await;
        // The file's folder is a file now: nothing can be written there.
        let folder = s.path.parent().unwrap().to_owned();
        fs::remove_dir_all(&folder).unwrap();
        fs::write(&folder, "").unwrap();
        let id = s.window.send(&s.d, save(draft(moved), REPLACE)).await;
        s.d.hotkey(reserved(1)).await;
        assert!(matches!(
            s.window.answer_to(id),
            Some(Outcome::Failed(Failure::Write(_)))
        ));
        withdrawn(&s, unwritten).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_save_whose_answer_does_not_come_in_time_writes_nothing() {
    local(async {
        let mut s = rebinding().await;
        let id = s.window.send(&s.d, moving()).await;
        sleep(SAVE_TIME - Duration::from_millis(10)).await;
        s.d.settle().await;
        assert_eq!(s.window.answer_to(id), None);
        // Ends at its deadline, not some time after.
        sleep(Duration::from_millis(20)).await;
        s.d.settle().await;
        let late = Some(Outcome::Failed(Failure::NotRegisteredInTime));
        assert_eq!(s.window.answer_to(id), late);
        // An answer that comes after changes nothing.
        s.d.hotkey(reserved(1)).await;
        assert_eq!(s.window.answer_to(id), late);
        withdrawn(&s, untouched).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_run_started_while_the_save_waits_keeps_its_settings() {
    local(async {
        let mut s = rebinding().await;
        let id = s.window.send(&s.d, moving()).await;
        // The old set still works: its hotkey starts a run meanwhile, which
        // ends the save at once, before the reader answers.
        s.d.press_hotkey().await;
        assert_eq!(s.window.answer_to(id), Some(Outcome::Busy));
        s.d.hotkey(reserved(1)).await;
        assert_eq!(s.window.answer_to(id), Some(Outcome::Busy));
        withdrawn(&s, untouched).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_window_that_goes_or_hotkeys_that_stop_end_the_save() {
    local(async {
        let s = rebinding().await;
        let mut first = s.window;
        first.send(&s.d, moving()).await;
        // A new window ends the first one's session, and its save.
        let mut second = Window::open(&s.opener);
        s.d.settle().await;
        assert_eq!(command(&s.d).await, Some(proposed(1)));
        assert_eq!(command(&s.d).await, Some(WITHDRAWN));
        let id = second.send(&s.d, moving()).await;
        assert_eq!(command(&s.d).await, Some(proposed(2)));
        let gone = Unavailable::ReadFailed("the message thread is gone".to_owned().into());
        s.d.hotkey(HotkeyEvent::Status(HotkeyStatus::Unavailable(gone.clone())))
            .await;
        let failed = Outcome::Failed(Failure::Hotkeys(gone));
        assert_eq!(second.answer_to(id), Some(failed));
        assert_eq!(command(&s.d).await, Some(WITHDRAWN));
        // The first save's answer, should it come, is not the second's.
        s.d.hotkey(reserved(1)).await;
        s.d.hotkey(reserved(2)).await;
        assert_eq!(command(&s.d).await, None);
        assert!(untouched(&s.path));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_quit_while_a_save_waits_drops_the_reader_and_writes_nothing() {
    local(async {
        let mut s = rebinding().await;
        s.window.send(&s.d, moving()).await;
        s.d.send(Message::Quit).await;
        assert_eq!(
            s.d.shared.steps(),
            [Step::ReaderStarted(Some(0)), Step::ReaderDropped(0)]
        );
        assert!(untouched(&s.path));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn without_a_reader_a_save_starts_one_with_the_old_set_and_waits_for_it() {
    local(async {
        let shared = Shared::default();
        shared.with(|r| {
            r.registered_triggers = true;
            r.reader_ends_with = Some(HotkeyEvent::Status(HotkeyStatus::Available));
        });
        let mut s = setup_with(Some("version = 1\n"), shared).await;
        // The first reader ended; the next one keeps running.
        s.d.shared.with(|r| r.reader_ends_with = None);
        let id = s.window.send(&s.d, moving()).await;
        // Nothing is written before the new reader holds the new set too.
        let started = s.d.shared.with(|r| r.bindings.clone());
        let asked = (started, commands(&s.d).await, s.window.answer_to(id));
        let old = vec![Bindings::default(), Bindings::default()];
        assert_eq!(asked, (old, vec![proposed(1)], None));
        assert!(untouched(&s.path));
        s.d.hotkey(reserved(1)).await;
        assert_eq!(s.window.answer_to(id), Some(Outcome::Saved));
        assert_eq!(on_the_file(&s.path).unwrap().hotkeys, moved_bindings());
        // It takes them in place of the old: not started a third time.
        assert_eq!(s.d.shared.with(|r| r.bindings.len()), 2);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_to_an_earlier_save_does_not_write_the_one_that_waits() {
    local(async {
        let s = rebinding().await;
        let mut first = s.window;
        first.send(&s.d, moving()).await;
        let mut second = Window::open(&s.opener);
        s.d.settle().await;
        let id = second.send(&s.d, moving()).await;
        // The first save's answer comes while the second waits.
        s.d.hotkey(reserved(1)).await;
        assert_eq!(second.answer_to(id), None);
        assert!(untouched(&s.path));
        s.d.hotkey(reserved(2)).await;
        assert_eq!(second.answer_to(id), Some(Outcome::Saved));
    })
    .await;
}
