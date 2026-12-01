//! Rebinding in place on a real message thread (#144): a proposal is
//! registered beside the reader's hotkeys, which keep working, and only a
//! commit lets go of the old ones. Run in the WN01 VM's desktop, as the
//! other registration tests are.

use windows_sys::Win32::UI::WindowsAndMessaging::WM_NULL;

use super::*;

/// `rare`'s clicking and recording swapped, and playback on F24: two
/// combinations the old set holds and one it does not.
fn swapped() -> Bindings {
    Bindings {
        toggle_clicking: rare().toggle_recording,
        toggle_recording: rare().toggle_clicking,
        toggle_playback: binding("Ctrl+Alt+Shift+F24"),
    }
}

fn proposal(operation: u64, bindings: Bindings) -> Option<Proposal> {
    Some(Proposal {
        operation,
        bindings,
    })
}

/// Waits until `binding` is free, at most [`ARRIVAL`].
fn freed(binding: Binding) {
    let deadline = Instant::now() + ARRIVAL;
    while !free(binding) {
        assert!(Instant::now() < deadline, "{binding} stayed registered");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A reader of `rare`, its first report taken.
fn reading(
    thread: &crate::message_thread::MessageThread,
) -> (HotkeyReading, mpsc::Receiver<HotkeyEvent>) {
    let (sink, received) = sink();
    let reading = thread.remote().read_hotkeys(rare(), own(), sink).unwrap();
    next(&received);
    assert_eq!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Available)
    );
    (reading, received)
}

fn reserved(operation: u64) -> HotkeyEvent {
    HotkeyEvent::Reserved {
        operation,
        refused: None,
    }
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn a_proposal_is_held_beside_the_old_set_and_only_a_commit_lets_go_of_it() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (reading, received) = reading(&thread);
    reading.propose(proposal(1, swapped())).unwrap();
    assert_eq!(next(&received), reserved(1));
    // Both sets are held: the old one whole, and F24 beside it.
    for binding in [rare().toggle_playback, swapped().toggle_playback] {
        assert!(!free(binding), "{binding}");
    }
    reading.commit(proposal(1, swapped()).unwrap()).unwrap();
    assert_eq!(
        next(&received),
        HotkeyEvent::Triggers(Triggers::bound(&swapped(), |b| setting_off(b.key())))
    );
    assert_eq!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Available)
    );
    // Only the combination no longer bound went.
    freed(rare().toggle_playback);
    for (_, binding) in swapped().actions() {
        assert!(!free(binding), "{binding}");
    }
    drop(reading);
    for (_, binding) in swapped().actions() {
        freed(binding);
    }
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
#[allow(unsafe_code)]
fn a_refused_combination_refuses_the_proposal_and_keeps_only_the_old_set() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let held = binding("Ctrl+Alt+Shift+F24");
    let vk = virtual_key(held.key()).unwrap();
    let modifiers = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
    // SAFETY: a hotkey of this test's thread, removed below.
    assert_ne!(
        unsafe { RegisterHotKey(null_mut(), 0xB02, modifiers, u32::from(vk)) },
        0
    );
    let (thread, _) = started();
    let (reading, received) = reading(&thread);
    // F20 is free, and goes again once F24 is refused.
    let proposed = Bindings {
        toggle_clicking: binding("Ctrl+Alt+Shift+F20"),
        ..swapped()
    };
    reading.propose(proposal(1, proposed)).unwrap();
    let refused = Unregistered {
        hotkey: held,
        why: NotRegistered::Taken,
    };
    assert_eq!(
        next(&received),
        HotkeyEvent::Reserved {
            operation: 1,
            refused: Some((Action::TogglePlayback, refused)),
        }
    );
    freed(proposed.toggle_clicking);
    for (_, binding) in rare().actions() {
        assert!(!free(binding), "{binding}");
    }
    drop(reading);
    thread.quit_and_join(JOIN).unwrap();
    // SAFETY: registered above by this thread.
    unsafe { UnregisterHotKey(null_mut(), 0xB02) };
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn a_withdrawn_proposal_or_the_readers_end_lets_go_of_it() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (reading, received) = reading(&thread);
    let f24 = swapped().toggle_playback;
    reading.propose(proposal(1, swapped())).unwrap();
    assert_eq!(next(&received), reserved(1));
    reading.propose(None).unwrap();
    freed(f24);
    assert!(!free(rare().toggle_playback), "the old set stays");
    // A reader that ends while a proposal is held leaves none registered.
    reading.propose(proposal(2, swapped())).unwrap();
    assert_eq!(next(&received), reserved(2));
    drop(reading);
    freed(f24);
    for (_, binding) in rare().actions() {
        freed(binding);
    }
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "registers hotkeys and presses keys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn a_withdrawal_whose_post_was_lost_is_caught_up_at_the_next_raw_event() {
    use crate::desktop::keys;
    // F19, which no hotkey here uses, by scan code.
    const F19: u16 = 0x68;
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (reading, received) = reading(&thread);
    let stops = Watching {
        release: false,
        stops: vec![Action::ToggleClicking],
    };
    reading.watch(stops).unwrap();
    reads(1);
    let f24 = swapped().toggle_playback;
    reading.propose(proposal(1, swapped())).unwrap();
    assert_eq!(next(&received), reserved(1));
    // The slot lets go of it, but no post tells the thread.
    if let Some(wish) = reading.remote.wanted().reader.as_mut() {
        wish.proposal = None;
    }
    assert!(!free(f24));
    let _up = LetGo(&[F19]);
    keys(&[(F19, true), (F19, false)]).unwrap();
    freed(f24);
    assert!(!free(rare().toggle_playback), "the old set stays");
    drop(reading);
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn a_withdrawal_whose_post_was_refused_is_caught_up_after_the_next_message() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (thread, _) = started();
    let (reading, received) = reading(&thread);
    let f24 = swapped().toggle_playback;
    reading.propose(proposal(1, swapped())).unwrap();
    assert_eq!(next(&received), reserved(1));
    // As a refused post leaves it: the slot lets go, nothing is on its
    // way, and no raw input is read, since nothing is watched.
    {
        let mut wanted = reading.remote.wanted();
        if let Some(wish) = wanted.reader.as_mut() {
            wish.proposal = None;
        }
        wanted.missed = true;
    }
    assert!(!free(f24));
    // Any message lets the thread catch up.
    reading.remote.post(WM_NULL, 0, 0).unwrap();
    freed(f24);
    assert!(!free(rare().toggle_playback), "the old set stays");
    drop(reading);
    thread.quit_and_join(JOIN).unwrap();
}

#[test]
#[ignore = "registers hotkeys, which needs a desktop: run in the WN01 VM through `vm run`"]
fn a_binding_windows_takes_for_one_already_held_shares_its_registration() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let enter = binding("Ctrl+Alt+Shift+Enter");
    let keypad_enter = binding("Ctrl+Alt+Shift+KPEnter");
    let old = Bindings {
        toggle_clicking: enter,
        ..rare()
    };
    let (thread, _) = started();
    let (first, received) = sink();
    let reading = thread.remote().read_hotkeys(old, own(), first).unwrap();
    next(&received);
    assert_eq!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Available)
    );
    // Keypad Enter is Enter to Windows: two of one set cannot both hold it.
    let both = Bindings {
        toggle_recording: keypad_enter,
        ..old
    };
    reading.propose(proposal(1, both)).unwrap();
    let shared = Unregistered {
        hotkey: keypad_enter,
        why: NotRegistered::Failed("another hotkey here is on the same key".to_owned().into()),
    };
    assert_eq!(
        next(&received),
        HotkeyEvent::Reserved {
            operation: 1,
            refused: Some((Action::ToggleRecording, shared)),
        }
    );
    // In place of Enter it takes Enter's registration, not refused as
    // taken by this program.
    let moved = Bindings {
        toggle_clicking: keypad_enter,
        ..rare()
    };
    reading.propose(proposal(2, moved)).unwrap();
    assert_eq!(next(&received), reserved(2));
    reading.commit(proposal(2, moved).unwrap()).unwrap();
    next(&received);
    assert_eq!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Available)
    );
    assert!(!free(enter), "the one registration stays");
    drop(reading);
    freed(enter);
    // A set that holds both already, the second refused, saves a change
    // elsewhere: the refusal it had refuses nothing.
    let (again, received) = sink();
    let reading = thread.remote().read_hotkeys(both, own(), again).unwrap();
    next(&received);
    assert!(matches!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Refused(_))
    ));
    let elsewhere = Bindings {
        toggle_playback: binding("Ctrl+Alt+Shift+F24"),
        ..both
    };
    reading.propose(proposal(3, elsewhere)).unwrap();
    assert_eq!(next(&received), reserved(3));
    drop(reading);
    freed(enter);
    // Keypad Enter for clicking beside a recording that holds Enter: the
    // new alias would leave recording without its hotkey, so it refuses.
    let working = Bindings {
        toggle_recording: enter,
        ..rare()
    };
    let (third, received) = sink();
    let reading = thread.remote().read_hotkeys(working, own(), third).unwrap();
    next(&received);
    assert_eq!(
        next(&received),
        HotkeyEvent::Status(HotkeyStatus::Available)
    );
    let alias = Bindings {
        toggle_clicking: keypad_enter,
        ..working
    };
    reading.propose(proposal(4, alias)).unwrap();
    let lost = Unregistered {
        hotkey: enter,
        why: NotRegistered::Failed("another hotkey here is on the same key".to_owned().into()),
    };
    assert_eq!(
        next(&received),
        HotkeyEvent::Reserved {
            operation: 4,
            refused: Some((Action::ToggleRecording, lost)),
        }
    );
    drop(reading);
    freed(enter);
    thread.quit_and_join(JOIN).unwrap();
}
