//! The controller's platform on Windows. Output is SendInput's, keeping the
//! table the watchdog releases from should the daemon die (M5 brief
//! decision 6): the daemon runs only with a watchdog attached, so no press
//! is ever sent without one. Hotkeys are registered on the message thread
//! (decision 9), but for while the settings window captures one, and the
//! thread also reads the screens (decision 10), shows the on-screen
//! display (WN11) and reads what a recording reads (#142).
//!
//! What the thread says of the hotkeys and of a recording comes on one
//! channel, in the order the thread heard it, each recording event stamped
//! there on the event clock and tagged with its recording, so the recorder
//! has a hotkey's press before the controller hears the hotkey, and nothing
//! heard for a recording that ended reaches the next. The stamps go up by
//! at least a microsecond each, so what the thread heard in one tick keeps
//! its order on the event clock: a position read before an event lands
//! before it, and after the events before it (WN09c).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use auto_clicker_backend_windows::watchdog::Table;
use auto_clicker_backend_windows::{
    HotkeyReading, RecordSink, Recorded, Remote, Sink, Wake, Watched, foreground_takes_input,
    local_time, per_monitor_aware,
};
use auto_clicker_core::controller::{
    HotkeyReader, HotkeySender, InputLifetime, LayoutSignal, LayoutWatch, OpenInput, Platform,
    ReadInput, ReaderCommand, View,
};
use auto_clicker_core::hotkeys::{DeviceId, HotkeyEvent, HotkeyStatus, Unavailable};
use auto_clicker_core::input::Input;
use auto_clicker_core::message::{NoOnScreen, NoPointer, NoScreens};
use auto_clicker_core::on_screen;
use auto_clicker_core::recording::{Layout, LocalTime, RecordingFeed, Stamp, recordings_dir};
use tokio::sync::{mpsc, watch};

/// The keys and buttons a recording reads, as one device: Windows keeps
/// one key state for the whole system.
const SYSTEM: DeviceId = DeviceId(0);

/// What the message thread said, in order.
enum Said {
    Hotkey(HotkeyEvent),
    Recorded {
        recording: u64,
        at: Duration,
        recorded: Recorded,
    },
}

/// The daemon's platform on Windows.
pub struct Windows {
    /// When the daemon started: the event clock counts from here.
    started: Instant,
    /// The table shared with the watchdog.
    table: Arc<Table>,
    /// What wakes the pass that sends owed releases again.
    wake: Arc<Wake>,
    /// The message thread, which registers the hotkeys; set once it runs,
    /// before the controller does.
    thread: Arc<OnceLock<Remote>>,
}

impl Windows {
    pub fn new(table: Arc<Table>, wake: Arc<Wake>, thread: Arc<OnceLock<Remote>>) -> Windows {
        Windows {
            started: Instant::now(),
            table,
            wake,
            thread,
        }
    }
}

impl Platform for Windows {
    type Backend = Watched;

    /// Output is opened for each run, as SendInput needs no device.
    const LIFETIME: InputLifetime = InputLifetime::PerRun;

    fn open_input(&mut self) -> OpenInput<Watched> {
        let (table, wake) = (Arc::clone(&self.table), Arc::clone(&self.wake));
        Box::pin(async move { Ok(Watched::open(table, wake)) })
    }

    /// Windows delivers the hotkeys, and the program's own key presses
    /// would set them off as the user's do.
    fn reports_triggers(&self) -> bool {
        true
    }

    fn foreground_takes_input(&self) -> bool {
        foreground_takes_input()
    }

    /// The settings window captures a hotkey from its own key events
    /// (decision 9): Windows hands it no key a registered hotkey takes.
    fn window_captures(&self) -> bool {
        true
    }

    /// Registers the hotkeys on the message thread for as long as the
    /// reader runs, and passes on what the controller wants the keyboard
    /// read for and which recording runs. A reader started for a capture
    /// registers none: the window captures, and no hotkey fires on what the
    /// user presses meanwhile. Capture runs only while nothing does, so no
    /// recording runs then either.
    fn read_input(&mut self, _own: Option<&Input<Watched>>, reading: ReadInput) -> HotkeyReader {
        let ReadInput {
            bindings,
            send,
            mut feed,
            capture,
            mut commands,
        } = reading;
        let thread = self.thread.get().cloned();
        let own = Arc::clone(&self.table);
        let started = self.started;
        Box::pin(async move {
            let failed = |why: String| {
                let why = Unavailable::ReadFailed(why.into());
                send.send(HotkeyEvent::Status(HotkeyStatus::Unavailable(why)));
            };
            if capture.is_some() {
                return std::future::pending().await;
            }
            let Some(thread) = thread else {
                return failed("the message thread is not running".to_owned());
            };
            let (said, mut heard) = mpsc::unbounded_channel();
            let (sink, record) = sinks(&said, started);
            let hotkeys = match thread.read_hotkeys(bindings, own, sink) {
                Ok(hotkeys) => hotkeys,
                Err(err) => return failed(format!("the message thread refused them: {err}")),
            };
            // A reader started again while a recording runs reads for it.
            follow(&hotkeys, &feed, &record, &send);
            loop {
                tokio::select! {
                    // `said` is held here, so the channel never closes.
                    Some(said) = heard.recv() => pass(said, &feed, &send),
                    command = commands.next() => command_thread(&hotkeys, command),
                    () = feed.changed() => follow(&hotkeys, &feed, &record, &send),
                }
            }
        })
    }

    fn event_clock(&self) -> Duration {
        self.started.elapsed()
    }

    /// The local time, which names recordings.
    fn local_time(&self) -> Option<LocalTime> {
        local_time()
    }

    /// The monitors in physical pixels, as the message thread last read
    /// them; it tells the controller when they change.
    fn layout(&self) -> Result<Layout, NoScreens> {
        self.thread
            .get()
            .map_or(Err(NoScreens::NotWhole), Remote::screens)
    }

    fn recordings_dir(&self) -> Option<PathBuf> {
        recordings_dir()
    }

    /// The message thread reads where the pointer is while a recording
    /// runs, in physical pixels as the screens are: only when the process
    /// is per-monitor DPI aware, which `main` asks for before any window
    /// exists, and the thread reads nothing otherwise.
    fn pointer(&self) -> Result<(), NoPointer> {
        if self.thread.get().is_none() {
            return Err(NoPointer::NoSource);
        }
        if !per_monitor_aware() {
            return Err(NoPointer::NotDpiAware);
        }
        Ok(())
    }

    /// Windows shows the display on any desktop (WN11): a screen it cannot
    /// show on is that screen's to log.
    fn on_screen(&self) -> Result<(), NoOnScreen> {
        Ok(())
    }

    /// The message thread tells the controller of new screens itself
    /// ([`Platform::layout`]); this hands it what the view says should show
    /// on them.
    fn watch_layout(
        &mut self,
        _feed: RecordingFeed,
        views: watch::Receiver<View>,
        _changed: LayoutSignal,
    ) -> LayoutWatch {
        let thread = self.thread.get().cloned();
        Box::pin(async move {
            if let Some(thread) = thread {
                on_screen::follow(views, thread).await;
            }
        })
    }
}

/// Where the message thread says what the hotkeys and a recording heard:
/// both into `said`, a recording's events stamped on the event clock when
/// their input happened, never before the last.
fn sinks(said: &mpsc::UnboundedSender<Said>, started: Instant) -> (Sink, RecordSink) {
    let hotkeys = said.clone();
    let sink: Sink = Arc::new(move |event| {
        // Closed only once the reader is gone, and with it the hotkeys.
        let _ = hotkeys.send(Said::Hotkey(event));
    });
    let recording = said.clone();
    let last = Mutex::new(Duration::ZERO);
    let record: RecordSink = Arc::new(move |id, recorded| {
        let when = match &recorded {
            Recorded::Heard(_, when) => *when,
            Recorded::Lost(_) => Instant::now(),
        };
        let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
        *last = after(*last, when.saturating_duration_since(started));
        let _ = recording.send(Said::Recorded {
            recording: id,
            at: *last,
            recorded,
        });
    });
    (sink, record)
}

/// The stamp of what was heard at `when` on the event clock, `last` the
/// stamp before it: never before it, and at least a microsecond after.
fn after(last: Duration, when: Duration) -> Duration {
    when.max(last.saturating_add(Duration::from_micros(1)))
}

/// Hands the thread what the controller asked of the reader. One whose
/// post Windows refused is caught up after the thread's next message, and
/// one the window is gone for goes with the daemon, which ends with it.
fn command_thread(hotkeys: &HotkeyReading, command: ReaderCommand) {
    let _ = match command {
        ReaderCommand::Watch(watching) => hotkeys.watch(watching),
        ReaderCommand::Propose(proposal) => hotkeys.propose(proposal),
        ReaderCommand::Commit(proposal) => hotkeys.commit(proposal),
        // The desktop's settings are Linux's.
        ReaderCommand::ConfigureShortcuts { .. } => Ok(()),
    };
}

/// Tells the thread which recording runs now, if any, by the count of
/// starts and stops that names it. A start that cannot reach the thread
/// stops the recording, which would record nothing.
fn follow(hotkeys: &HotkeyReading, feed: &RecordingFeed, record: &RecordSink, send: &HotkeySender) {
    let generation = feed.generation();
    let recording = feed.recording().then(|| (generation, Arc::clone(record)));
    let starts = recording.is_some();
    if let Err(err) = hotkeys.record(recording)
        && starts
    {
        let why = format!("the message thread refused the recording: {err}");
        send.send(HotkeyEvent::RecordingLost {
            recording: generation,
            why: why.into(),
        });
    }
}

/// Passes on what the thread said: hotkey events to the controller, and
/// what a recording heard to its recorder while it still runs.
fn pass(said: Said, feed: &RecordingFeed, send: &HotkeySender) {
    match said {
        Said::Hotkey(event) => send.send(event),
        Said::Recorded {
            recording,
            at,
            recorded: Recorded::Heard(heard, _),
        } => feed.heard(
            SYSTEM,
            Stamp {
                recording,
                time: at,
            },
            heard,
        ),
        // The controller checks it is still for the recording that runs.
        Said::Recorded {
            recording,
            recorded: Recorded::Lost(why),
            ..
        } => send.send(HotkeyEvent::RecordingLost { recording, why }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_go_up_by_a_microsecond_at_least() {
        let micros = Duration::from_micros;
        // Later than the last: as it happened.
        assert_eq!(after(micros(10), micros(500)), micros(500));
        // At or before the last, as in one tick: just after it.
        assert_eq!(after(micros(500), micros(500)), micros(501));
        assert_eq!(after(micros(500), micros(20)), micros(501));
        assert_eq!(after(Duration::MAX, micros(20)), Duration::MAX);
    }
}
