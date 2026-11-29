//! The daemon's pass (WN06d): a thread of its own sends again what the
//! daemon's runs left owed, so a run's press or release never waits on it
//! (M5 brief decision 6).
//!
//! While nothing is owed the thread sleeps on its wake and its stop, with
//! no hooks. A run's release that may not have arrived moves its cell from
//! held to owed and sets the wake ([`Wake`]), as does an unlock, a
//! reconnect or a session read the message thread hears; the thread then runs WN06b's wait
//! ([`super::send_until_delivered`]) over the table, hooked, the wake among
//! what it sleeps on, until nothing is owed, and sleeps again. A stop ends
//! either wait at once.
//!
//! Once the watchdog has ended and the controller with it, the thread
//! outlives it ([`Pass::outlive_watchdog`]): it takes the watchdogs' mutex,
//! says so, and stays as a watchdog would until every release is delivered
//! or the session ends.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use auto_clicker_core::input::InputBackend;
use auto_clicker_core::log;
use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects,
};

use super::{Also, Ended, Resend, Stop, Via, send_until_delivered, wake_here};
use crate::output::Output;
use crate::watchdog::{Owed, Stayed, Table, stay};
use crate::watched::{Desktop, Probe};

/// What wakes the daemon's pass: an event that stays set until the pass's
/// wait takes it, so a wake set while a pass runs is not lost.
#[derive(Debug)]
pub struct Wake(OwnedHandle);

impl Wake {
    /// A wake not yet set.
    ///
    /// # Errors
    /// Windows could not create the event.
    #[allow(unsafe_code)]
    pub(crate) fn new() -> io::Result<Wake> {
        // SAFETY: default security, auto reset, not signalled, no name.
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new handle that nothing else owns.
        Ok(Wake(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    /// Wakes the pass. Never waits: a run's release calls it.
    #[allow(unsafe_code)]
    pub fn set(&self) {
        // SAFETY: the event is open for as long as `self`.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }

    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    /// Whether it was set, taken if so.
    #[cfg(test)]
    #[allow(unsafe_code)]
    pub(crate) fn taken(&self) -> bool {
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: the event is open; no wait.
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
    }
}

/// The wake, as what WN06b's wait also sleeps on: taken, it calls for a
/// pass, which reads the table again.
struct Waking<'a>(&'a Wake);

impl Also for Waking<'_> {
    fn handle(&self) -> Option<HANDLE> {
        Some(self.0.raw())
    }

    fn taken(&mut self, _abandoned: bool) {
        wake_here();
    }
}

/// What the pass thread said once told to outlive the watchdog.
#[derive(Debug, PartialEq, Eq)]
pub enum Outliving {
    /// Nothing was owed: the thread has ended.
    Nothing,
    /// It holds the watchdogs' mutex, and sends what is owed until it is
    /// delivered or the session ends.
    Staying,
    /// It could not take the watchdogs' mutex (logged), or waits for an
    /// earlier watchdog to let go of it, and sends what is owed all the
    /// same: a new start could run beside it.
    Unheld,
    /// It said nothing in time, or had ended.
    Silent,
}

/// The daemon's pass thread, until stopped.
pub struct Pass {
    wake: Arc<Wake>,
    stop: Arc<Stop>,
    /// Set before the stop when the watchdog has ended.
    outlive: Arc<AtomicBool>,
    said: mpsc::Receiver<Outliving>,
    done: mpsc::Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl Pass {
    /// Starts the pass over `table`, sending through SendInput's output.
    ///
    /// # Errors
    /// The wake, the stop or the thread could not be created.
    pub fn spawn(table: Arc<Table>) -> io::Result<Pass> {
        Pass::spawn_with(table, || Via {
            output: Output::bare(),
            probe: Desktop,
        })
    }

    /// Starts the pass over `table`, sending through what `via` makes on
    /// the thread.
    pub(crate) fn spawn_with<O, P>(
        table: Arc<Table>,
        via: impl FnOnce() -> Via<O, P> + Send + 'static,
    ) -> io::Result<Pass>
    where
        O: InputBackend,
        P: Probe,
    {
        let wake = Arc::new(Wake::new()?);
        let stop = Arc::new(Stop::new()?);
        let outlive = Arc::new(AtomicBool::new(false));
        let (say, said) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let shared = (Arc::clone(&wake), Arc::clone(&stop), Arc::clone(&outlive));
        let thread = thread::Builder::new()
            .name("resend".to_owned())
            .spawn(move || {
                let (wake, stop, outlive) = shared;
                live(&table, &wake, &stop, &mut via());
                if outlive.load(Ordering::Acquire) {
                    after_watchdog(&table, &say);
                }
                let _ = finished.send(());
            })?;
        Ok(Pass {
            wake,
            stop,
            outlive,
            said,
            done,
            thread: Some(thread),
        })
    }

    /// What wakes the pass: a run's release that may not have arrived, an
    /// unlock, a reconnect, a session read.
    pub fn wake(&self) -> Arc<Wake> {
        Arc::clone(&self.wake)
    }

    /// Stops the pass and waits for its thread, at most `within`; whether
    /// it ended in time. What is still owed, the watchdog sends.
    pub fn stop(mut self, within: Duration) -> bool {
        self.stop.set();
        let ended = !matches!(
            self.done.recv_timeout(within),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        if ended && let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        ended
    }

    /// The watchdog has ended, and the controller with it: tells the
    /// thread to stay until what is owed is delivered, and waits at most
    /// `within` for it to say whether it holds the watchdogs' mutex (or
    /// that nothing is owed).
    pub fn outlive_watchdog(&mut self, within: Duration) -> Outliving {
        self.outlive.store(true, Ordering::Release);
        self.stop.set();
        self.said.recv_timeout(within).unwrap_or(Outliving::Silent)
    }

    /// Waits for the thread to end, without a deadline: once it outlives
    /// the watchdog, it ends when every release is delivered or the session
    /// ends (as the watchdog's own wait does), or at once if it failed.
    pub fn join(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Pass {
    /// Ends the pass's wait without waiting for its thread.
    fn drop(&mut self) {
        self.stop.set();
    }
}

/// The pass while the daemon's controller runs: sleeps until woken, and
/// while the table owes anything, sends it again; until `stop`, or a wait
/// that fails (logged).
fn live<O: InputBackend, P: Probe>(
    table: &Arc<Table>,
    wake: &Wake,
    stop: &Stop,
    via: &mut Via<O, P>,
) {
    let mut resend = Resend::over(Arc::clone(table));
    loop {
        match idle(wake, stop) {
            Ok(true) => return,
            Ok(false) => {}
            Err(err) => return failed(&err),
        }
        // A wake for something held, or for nothing, hooks nothing.
        if table.owed().is_empty() {
            continue;
        }
        match send_until_delivered(&mut resend, via, stop, Some(&mut Waking(wake))) {
            Ended::Delivered => log::line(format_args!(
                "auto-clicker: the releases owed were sent again and delivered"
            )),
            Ended::Stopped => return,
            Ended::Failed(err) => return failed(&err),
        }
    }
}

/// Logs why the pass ended on its own.
fn failed(err: &io::Error) {
    log::line(format_args!(
        "auto-clicker: releases are no longer sent again while the daemon runs ({err}); \
         the watchdog sends what is owed when the daemon ends"
    ));
}

/// Sleeps on `wake` and `stop`, nothing else: whether it was stopped.
#[allow(unsafe_code)]
fn idle(wake: &Wake, stop: &Stop) -> io::Result<bool> {
    let both: [HANDLE; 2] = [stop.raw(), wake.raw()];
    // SAFETY: both handles are open for the call, owned by the caller.
    let woken = unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) };
    match woken {
        WAIT_OBJECT_0 => Ok(true),
        woken if woken == WAIT_OBJECT_0 + 1 => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The pass once the watchdog ended: whatever the table holds is owed now,
/// any state but free, as the watchdog would read it; nothing presses any
/// more. Says whether it stays, then stays until done.
fn after_watchdog(table: &Table, say: &mpsc::Sender<Outliving>) {
    let owed = Owed::parse(&table.copy());
    if owed.items().is_empty() {
        let _ = say.send(Outliving::Nothing);
        return;
    }
    let mut resend = Resend::new(owed.items().iter().copied());
    let stayed = stay(&mut resend, "auto-clicker", |holds| {
        let _ = say.send(if holds {
            Outliving::Staying
        } else {
            Outliving::Unheld
        });
    });
    match stayed {
        Stayed::Delivered => log::line(format_args!(
            "auto-clicker: the releases owed when the watchdog ended are delivered"
        )),
        Stayed::SessionEnds(left) => log::line(format_args!(
            "auto-clicker: the session ends with {left} releases maybe not delivered"
        )),
        Stayed::Failed(err, left) => log::line(format_args!(
            "auto-clicker: {left} releases maybe not delivered are no longer sent again: {err}"
        )),
    }
}

#[cfg(test)]
mod tests;
