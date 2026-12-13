//! Rebinding in place (#144, M5 brief decision 9): a save's bindings are
//! registered beside the reader's own, which keep working, and taken in
//! place of them once the file holds them, or let go of again. A
//! combination both sets bind keeps its one registration: Windows refuses a
//! second one of the same combination on the same window.
//!
//! What the runtime wants is a level in the slot, as the rest of it is: the
//! proposal named there is reserved once and answered once, a reservation
//! the slot no longer names is let go of, and bindings that differ from the
//! active ones take the reservation that holds them.

use std::cell::Cell;

use auto_clicker_core::controller::Proposal;
use auto_clicker_core::hotkeys::{
    Action, Binding, Bindings, HotkeyEvent, HotkeyStatus, NotRegistered, Registered, Triggers,
    Unregistered, Watching,
};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;

use super::{
    Active, Combinations, RawKeyboard, Said, combination, register_one, registered_key, set_off_by,
    setting_off_by,
};

/// The hotkey ids a program may use run from 0 to 0xBFFF; 0 is left out.
const HOTKEY_IDS: i32 = 0xC000;

thread_local! {
    /// The id the next hotkey registered on this thread tries first.
    pub(super) static NEXT_ID: Cell<i32> = const { Cell::new(1) };
}

/// A hotkey id none of `live` is: each registration takes the next in
/// turn, so a `WM_HOTKEY` still queued for one let go of matches nothing
/// until the ids come round again, after 49,151 registrations.
pub(super) fn next_id(live: &[i32]) -> i32 {
    loop {
        let id = NEXT_ID.get();
        NEXT_ID.set(if id + 1 >= HOTKEY_IDS { 1 } else { id + 1 });
        if !live.contains(&id) {
            return id;
        }
    }
}

/// A set of bindings registered beside the active ones.
pub(super) struct Reserved {
    /// The proposal it answers; 0 for one made at a commit.
    operation: u64,
    bindings: Bindings,
    /// The hotkey id Windows reports and the action, for each binding it
    /// holds: the active set's own id where that holds the combination.
    ids: Vec<(i32, Action)>,
    /// The combination each of those ids holds.
    combinations: Combinations,
    /// Those registered for it alone, let go of with it.
    fresh: Vec<i32>,
    /// What Windows refused, each with its action and whether the action
    /// keeps a binding refused already ([`Active::refused_already`]), which
    /// does not refuse a save.
    refused: Vec<(Action, Unregistered, bool)>,
}

impl Reserved {
    /// Why `binding` cannot join: another of its bindings already holds its
    /// combination (Ctrl+Enter beside Ctrl+keypad Enter), which Windows
    /// would refuse as taken, though by this program.
    fn sharing(&self, binding: Binding) -> Option<NotRegistered> {
        let here = combination(binding)?;
        self.combinations
            .iter()
            .any(|&(_, held)| held == here)
            .then(|| {
                NotRegistered::Failed("another hotkey here is on the same key".to_owned().into())
            })
    }

    /// The virtual key the registration holding `binding` was made with,
    /// if one holds it.
    fn held_key(&self, binding: Binding) -> Option<u16> {
        let &(id, _) = self
            .ids
            .iter()
            .find(|&&(_, action)| self.bindings.binding(action) == binding)?;
        let &(_, (_, vk)) = self.combinations.iter().find(|&&(held, _)| held == id)?;
        u16::try_from(vk).ok()
    }

    /// The first refusal of a combination the active set does not bind.
    fn new_refusal(&self) -> Option<(Action, Unregistered)> {
        self.refused
            .iter()
            .find(|(_, _, old)| !old)
            .map(|(action, refused, _)| (*action, refused.clone()))
    }

    /// Lets go of what it registered alone.
    pub(super) fn let_go(&self, hwnd: HWND) {
        for &id in &self.fresh {
            unregister(hwnd, id);
        }
    }
}

/// What the slot asks of the active reader beyond its own registration.
pub(super) struct Wanted {
    pub(super) bindings: Bindings,
    pub(super) proposal: Option<Proposal>,
}

/// Brings `active` up to `wanted`: takes new bindings in place of its own,
/// lets go of a reservation no longer named, and reserves a proposal not
/// answered yet. What that says, in order.
pub(super) fn follow(
    hwnd: HWND,
    active: &mut Active,
    wanted: &Wanted,
    keyboard: &mut RawKeyboard<'_>,
) -> Vec<Said> {
    let mut said = Vec::new();
    // First: a commit takes the reservation the next step would let go of.
    if wanted.bindings != active.bindings {
        said.extend(commit(hwnd, active, wanted.bindings, keyboard));
    }
    let_go_behind(hwnd, active, wanted);
    if let Some(proposal) = wanted
        .proposal
        .filter(|p| active.proposed != Some(p.operation))
    {
        said.push(propose(hwnd, active, proposal));
    }
    said
}

/// Lets go of a reservation the slot no longer names, unless a commit
/// still to come takes it: what [`follow`] would, without the rest.
pub(super) fn let_go_behind(hwnd: HWND, active: &mut Active, wanted: &Wanted) {
    if wanted.bindings != active.bindings {
        return;
    }
    let named = wanted.proposal.map(|proposal| proposal.operation);
    if let Some(reserved) = active.reserved.take_if(|r| Some(r.operation) != named) {
        reserved.let_go(hwnd);
    }
}

/// Reserves `proposal` beside the active set and answers it: all of it
/// held, or the first combination Windows refused, and then nothing.
fn propose(hwnd: HWND, active: &mut Active, proposal: Proposal) -> Said {
    let Proposal {
        operation,
        bindings,
    } = proposal;
    active.proposed = Some(operation);
    let reserved = reserve(hwnd, active, operation, bindings);
    let refused = reserved.new_refusal();
    match refused {
        Some(_) => reserved.let_go(hwnd),
        None => active.reserved = Some(reserved),
    }
    Said::Hotkey(HotkeyEvent::Reserved { operation, refused })
}

/// Registers each of `bindings` beside the active set, reusing the active
/// set's registration of a combination it holds already. A binding the
/// active set has but Windows refused it is tried again.
fn reserve(hwnd: HWND, active: &Active, operation: u64, bindings: Bindings) -> Reserved {
    let mut reserved = Reserved {
        operation,
        bindings,
        ids: Vec::new(),
        combinations: Vec::new(),
        fresh: Vec::new(),
        refused: Vec::new(),
    };
    for (action, binding) in bindings.actions() {
        if let Some(why) = reserved.sharing(binding) {
            let refused = Unregistered {
                hotkey: binding,
                why,
            };
            let before = active.refused_already(action, binding);
            reserved.refused.push((action, refused, before));
            continue;
        }
        // A combination held already is checked again: the layouts may
        // have changed since it was registered.
        if let Some(why) = super::not_yet(binding) {
            let old = active.refused_already(action, binding);
            let refused = Unregistered {
                hotkey: binding,
                why,
            };
            reserved.refused.push((action, refused, old));
            continue;
        }
        if let Some((id, held)) = active.holding(binding) {
            reserved.ids.push((id, action));
            reserved.combinations.push((id, held));
            continue;
        }
        let live: Vec<i32> = active
            .ids
            .iter()
            .chain(&reserved.ids)
            .map(|&(id, _)| id)
            .collect();
        let id = next_id(&live);
        match register_one(hwnd, id, binding) {
            Ok(held) => {
                reserved.ids.push((id, action));
                reserved.combinations.push((id, held));
                reserved.fresh.push(id);
            }
            Err(why) => {
                let old = active.refused_already(action, binding);
                let refused = Unregistered {
                    hotkey: binding,
                    why,
                };
                reserved.refused.push((action, refused, old));
            }
        }
    }
    reserved
}

/// Takes `bindings` in place of the active set's: from the reservation
/// that holds them, or, should none (a lost post), registered beside the
/// old ones now. Then the old ones no longer bound go, and the reader hears
/// the triggers and what Windows refused, as from a new registration.
fn commit(
    hwnd: HWND,
    active: &mut Active,
    bindings: Bindings,
    keyboard: &mut RawKeyboard<'_>,
) -> Vec<Said> {
    let reserved = match active.reserved.take_if(|r| r.bindings == bindings) {
        Some(reserved) => reserved,
        None => reserve(hwnd, active, 0, bindings),
    };
    for &(id, _) in &active.ids {
        if !reserved.ids.iter().any(|&(kept, _)| kept == id) {
            unregister(hwnd, id);
        }
    }
    let taken = reserved
        .ids
        .iter()
        .map(|&(_, action)| (action, bindings.binding(action)))
        .collect();
    // The keys come from the virtual key each registration holds, which a
    // layout changed since the reservation does not move.
    let held = |binding: Binding| {
        reserved
            .held_key(binding)
            .or_else(|| registered_key(binding))
    };
    let triggers = Triggers::bound(&bindings, |binding| {
        setting_off_by(binding.key(), held(binding))
    });
    // Only the matcher changes: the recording, and the keyboard read for
    // it, stay. Nothing is watched until the slot says so again.
    active.registered.end(keyboard);
    active.registered = Registered::new(taken, |binding| set_off_by(binding.key(), held(binding)));
    active.watching = Watching::default();
    active.ids = reserved.ids;
    active.combinations = reserved.combinations;
    active.bindings = bindings;
    let refused: Vec<Unregistered> = reserved
        .refused
        .into_iter()
        .map(|(_, refused, _)| refused)
        .collect();
    let status = if refused.is_empty() {
        HotkeyStatus::Available
    } else {
        HotkeyStatus::Refused(refused)
    };
    vec![
        Said::Hotkey(HotkeyEvent::Triggers(triggers)),
        Said::Hotkey(HotkeyEvent::Status(status)),
    ]
}

impl Active {
    /// The id of the active set's registration of `binding`'s combination
    /// on this thread's layout now, and that combination, if it holds one:
    /// matched against what each id was registered with, so a layout
    /// changed since never reuses an id Windows holds for another key.
    fn holding(&self, binding: Binding) -> Option<(i32, (u32, u32))> {
        let here = combination(binding)?;
        self.combinations
            .iter()
            .find(|&&(_, held)| held == here)
            .copied()
    }

    /// Whether `action` keeps `binding`, which Windows did not register
    /// for it in the active set: refused already, it refuses no save.
    fn refused_already(&self, action: Action, binding: Binding) -> bool {
        self.bindings.binding(action) == binding
            && !self.ids.iter().any(|&(_, held)| held == action)
    }
}

/// Unregisters hotkey `id` of this thread's window.
#[allow(unsafe_code)]
pub(super) fn unregister(hwnd: HWND, id: i32) {
    // SAFETY: `hwnd` is this thread's window, which registered `id`. A
    // failure leaves a hotkey that goes with the window.
    unsafe { UnregisterHotKey(hwnd, id) };
}
