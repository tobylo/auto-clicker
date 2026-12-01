//! A save that changes the hotkeys where the system registers them
//! (Windows: M5 brief decision 9): the reader registers the new set beside
//! the old one, the file is written only once all of it is held, and the
//! old set goes only after. A combination the system refuses refuses the
//! save, naming its field, and the old set keeps working; so does a write
//! that fails, a deadline that passes, the window going and a run that
//! started meanwhile. Each lets go of what the proposal registered.

use std::time::Duration;

use tokio::time::Instant;

use super::capture::{Kind, Pending, Saving};
use super::hotkeys::{Proposal, ReaderCommand};
use super::{Controller, Platform};
use crate::config::{Config, Field, Reason, Refusal};
use crate::hotkeys::{Action, Unregistered};
use crate::window::Outcome;

/// How long a save waits for the reader to register its hotkeys, which
/// takes milliseconds: beyond this, the message thread is stuck, and the
/// save ends with nothing written.
pub(crate) const SAVE_TIME: Duration = Duration::from_secs(5);

impl<P: Platform> Controller<P> {
    /// Whether saving `config` registers its hotkeys first.
    pub(super) fn rebinds(&self, config: &Config) -> bool {
        self.platform.rebinds_in_place() && config.hotkeys != self.config.hotkeys
    }

    /// Asks the reader to register `config`'s hotkeys beside its own, for
    /// request `id`, whose answer comes when the reader's does.
    pub(super) fn propose(&mut self, id: u64, config: Config, replace: bool) -> Option<Outcome> {
        let Some(deadline) = Instant::now().checked_add(SAVE_TIME) else {
            return Some(Outcome::Busy);
        };
        let operation = self.settings.next_operation();
        let proposal = Proposal {
            operation,
            bindings: config.hotkeys,
        };
        if !self.hotkeys.command(ReaderCommand::Propose(Some(proposal))) {
            // A reader that ended holds nothing, and would check nothing: one
            // started now registers the old set, then the proposal. Should
            // it not take the proposal, the save ends at its deadline,
            // unwritten.
            self.restart_reader();
            self.hotkeys.command(ReaderCommand::Propose(Some(proposal)));
        }
        let saving = Saving {
            operation,
            config,
            replace,
        };
        self.settings.pending = Some(Pending::save(id, deadline, saving));
        None
    }

    /// The reader answered the proposal `operation`. An answer to any
    /// other than the save pending, or after its deadline, is dropped: the
    /// save it was for let go of it already.
    pub(super) fn reserved(&mut self, operation: u64, refused: Option<(Action, Unregistered)>) {
        self.pending_expired();
        let ours = |p: &mut Pending| matches!(&p.kind, Kind::Save(s) if s.operation == operation);
        let Some(pending) = self.settings.pending.take_if(ours) else {
            return;
        };
        let Kind::Save(saving) = pending.kind else {
            return;
        };
        let outcome = self.finish_save(*saving, refused);
        self.answer(pending.id, outcome);
    }

    /// Writes a save whose hotkeys the reader holds beside its own, and has
    /// it take them in place of the old; or lets go of them, and says why.
    fn finish_save(&mut self, saving: Saving, refused: Option<(Action, Unregistered)>) -> Outcome {
        let Saving {
            operation,
            config,
            replace,
        } = saving;
        if let Some((action, refused)) = refused {
            self.withdraw();
            let reason = Reason::NotRegistered(refused);
            return Outcome::Refused(Refusal::new(Field::Hotkey(action), reason));
        }
        match self.write(&config, replace) {
            Ok(outcome) => {
                // A reader that went meanwhile holds nothing: the next one
                // starts with what was saved.
                let proposal = Proposal {
                    operation,
                    bindings: config.hotkeys,
                };
                let held = self.hotkeys.command(ReaderCommand::Commit(proposal));
                self.use_saved(config, held);
                outcome
            }
            Err(outcome) => {
                self.withdraw();
                outcome
            }
        }
    }

    /// A run, its start or a recording that came while a save waits (the
    /// tray, a hotkey of the old set) ends the save: it keeps the settings
    /// it started with, and the proposal is let go of, asked before a run is
    /// first polled. A press the run makes before the message thread lets
    /// go, a few milliseconds at most, Windows takes for the reservation,
    /// which fires nothing. Called before each wait, the one place every
    /// way out of idle passes.
    pub(super) fn end_save_unless_idle(&mut self) {
        if !self.idle() {
            self.end_save(Outcome::Busy);
        }
    }

    /// Ends the save pending, if one is, with `outcome`, letting go of what
    /// its proposal registered.
    pub(super) fn end_save(&mut self, outcome: Outcome) {
        let is_save = |p: &mut Pending| matches!(p.kind, Kind::Save(_));
        let Some(pending) = self.settings.pending.take_if(is_save) else {
            return;
        };
        self.withdraw();
        self.answer(pending.id, outcome);
    }

    /// Has the reader let go of what the last proposal registered. A
    /// reader that is gone took it with it.
    fn withdraw(&self) {
        self.hotkeys.command(ReaderCommand::Propose(None));
    }
}
