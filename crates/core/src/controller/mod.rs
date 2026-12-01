//! The daemon's controller: the one owner of what the program is doing.
//!
//! The tray, the session watcher and signal handlers send it [`Message`]s; the
//! input reader sends it hotkey events. Nothing else starts or stops a run or
//! a recording, opens the input devices or changes the mode. After every
//! change the controller publishes a [`View`] for the tray to show.
//!
//! The controller runs as one future on the daemon's single thread. The run
//! (clicking, or playing a recording), the hotkey reader and an open of the
//! input devices are futures it polls in its own loop, so whatever happens to
//! the controller happens to them. Every wait it has (the tray countdown, the
//! wait for the hotkey's modifiers to come up, an open that waits on the
//! desktop's permission dialog) is a branch of that loop's one `select!`,
//! beside every message, so a stop or a shutdown ends it at once.
//!
//! Clicking and playback are the two kinds of run. A start of either goes
//! through the same states and the same open of the devices, carrying what
//! it will run ([`Job`]), and a run of either kind is one [`Running`]: what
//! stops one stops the other.

mod capture;
mod desktop;
mod hotkeys;
mod pick;
mod playback;
mod rebind;
mod recording;
mod recordings;
mod screen;
mod session;
mod settings;
mod view;

use std::future::{Future, pending, poll_fn};
use std::mem;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep_until};

pub use hotkeys::{HotkeyReader, HotkeySender, Proposal, ReaderCommand, ReaderCommands};
pub use recordings::WINDOW_RECORDINGS;
pub use screen::{LayoutSignal, LayoutWatch};
pub use session::{Blocked, SessionFacts};
pub use settings::{WindowLink, WindowOpener};
pub use view::{Activity, Hotkey, Listed, NoRecording, Route, Routes, View, describe, duration};

use crate::clicker::run;
use crate::config::Config;
use crate::hotkeys::{
    Action, Binding, Bindings, Capture, HotkeyEvent, HotkeyStatus, Unavailable, Watching,
};
use crate::input::{Input, InputBackend, InputError};
use crate::message::{
    ConfigProblem, Hindrance, InputFailure, NoOnScreen, NoPointer, NoScreens, Notice, Problem,
    Start, Stop, Titled,
};
use crate::recording::{FileName, Layout, LocalTime, RecordingFeed, RecordingSlot, System};
use crate::run::{Ended, RunEnd, Signals};
use crate::window::{CaptureEnd, Outcome};
use hotkeys::HotkeySource;
use playback::{Playing, Screens};
use recordings::Shelf;
use screen::LayoutSource;

/// How long a start from the hotkey waits for the hotkey's modifiers to come
/// up before it is cancelled.
pub const RELEASE_WAIT: Duration = Duration::from_secs(30);

/// How long playback started from the hotkey waits for the hotkey's
/// modifiers to come up before it starts anyway.
pub const PLAY_RELEASE_WAIT: Duration = Duration::from_secs(2);

/// How many recordings the tray lists, newest first.
pub const LISTED_RECORDINGS: usize = 10;

/// What the tray, the session watcher and signal handlers ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// Start clicking after the tray countdown. Ignored unless idle.
    Start,
    /// Stop clicking or playback, or cancel a start of either that has not
    /// begun. Ignored unless one runs or is about to.
    Stop,
    /// Play this recording after the tray countdown. Ignored unless idle.
    Play(FileName),
    /// Start recording after the tray countdown. Ignored unless idle.
    Record,
    /// Stop and save the recording, trimming the trip to the tray, or cancel
    /// a recording that has not begun.
    StopRecording,
    /// The tray menu opened: a stop from it is on its way.
    MenuOpened,
    /// Stop everything and end the controller: the tray's Quit, SIGTERM or
    /// SIGINT.
    Quit,
    /// The session's state changed: why clicking and recording may not run,
    /// or `None` when they may. Anything but `None` stops clicking and
    /// playback, and stops and saves a recording.
    Session(Option<Blocked>),
    /// logind asked the session to lock: stop now. The lock itself arrives
    /// as [`Message::Session`].
    LockRequested,
    /// The machine is about to sleep; the n-th such notice. Stops clicking
    /// and refuses starts like [`Blocked::Sleeping`], until a
    /// [`Message::Session`] says otherwise. Once nothing is held any more,
    /// the controller reports `n` on [`Links::released_for_sleep`], so the
    /// sender can let the machine sleep.
    Sleep(u64),
    /// [`Platform::layout`] changed, or became unknown. A playback that
    /// moves to positions on the old layout stops.
    LayoutChanged,
}

/// Where to reach a controller, and what it reports.
pub struct Links {
    /// Where to send it messages.
    pub send: mpsc::UnboundedSender<Message>,
    /// What it shows.
    pub view: watch::Receiver<View>,
    /// The last [`Message::Sleep`] it handled, reported once nothing was
    /// held any more. Starts at 0.
    pub released_for_sleep: watch::Receiver<u64>,
}

/// Opening the input devices: it may wait on the user (a permission
/// dialog), so the controller polls it beside everything else, and drops it
/// to cancel.
pub type OpenInput<B> = Pin<Box<dyn Future<Output = Result<Input<B>, InputError>>>>;

/// Resolves when the input devices stopped working without a write saying
/// so: the desktop ended the session. Never resolves on a backend that
/// cannot tell.
pub type InputLoss = Pin<Box<dyn Future<Output = InputError>>>;

/// How long a platform's input devices live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputLifetime {
    /// Opened once and kept between runs. They are input devices the hotkey
    /// reader can see, so the reader stops before each open and starts again
    /// after it, knowing them (the kernel backend).
    Kept,
    /// Opened for each run and closed when it ends. The hotkey reader cannot
    /// see them and keeps running while one opens (the portal backend: the
    /// desktop shows that remote input is active only while a run lasts).
    PerRun,
}

/// Where a platform's input reader gets its hotkeys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputReader {
    /// From the keyboards: it reads device nodes, tells the program's own
    /// devices from the user's, and can feed a recording.
    Devices,
    /// From the desktop's shortcuts: it reads no device, so it runs through
    /// every open, cannot feed a recording, and cannot tell the program's
    /// own key output from the user's. It reports the desktop's triggers.
    Desktop,
}

impl From<InputReader> for Route {
    /// The route a reader's hotkeys take.
    fn from(reader: InputReader) -> Route {
        match reader {
            InputReader::Devices => Route::Kernel,
            InputReader::Desktop => Route::Portal,
        }
    }
}

/// What the controller needs from the platform: its input devices, an input
/// reader that ignores them, and the clocks and directory recordings need.
pub trait Platform {
    type Backend: InputBackend + 'static;

    /// How long the devices live.
    const LIFETIME: InputLifetime;

    /// The route its devices take.
    const OUTPUT: Route = Route::Kernel;

    /// The system it runs on, whose screens a recording's positions must
    /// have been taken on to play (M5 brief decision 11).
    fn system(&self) -> System {
        System::CURRENT
    }

    /// Opens the input devices. The future owns what it opened so far:
    /// dropping it part way closes that again.
    fn open_input(&mut self) -> OpenInput<Self::Backend>;

    /// Watches `input` for a loss that no write reports, such as the desktop
    /// ending the session while a button is held. The default never fires.
    fn input_lost(&self, input: &Input<Self::Backend>) -> InputLoss {
        let _ = input;
        Box::pin(pending())
    }

    /// Where the input reader gets its hotkeys.
    fn input_reader(&self) -> InputReader {
        InputReader::Devices
    }

    /// Whether the reader reports the triggers its hotkeys fire on
    /// ([`HotkeyEvent::Triggers`]), which the program's own key presses
    /// would set off: the desktop's shortcuts, and the hotkeys Windows
    /// delivers for the bindings the program registered (M5 brief
    /// decision 9). No run then presses a trigger's key, and until the
    /// first report, no key at all.
    fn reports_triggers(&self) -> bool {
        reports_triggers(self.input_reader())
    }

    /// Whether the settings window captures hotkeys from its own key
    /// events, while the reader registers none (Windows: M5 brief decision
    /// 9), rather than the reader capturing from the keyboards. The
    /// default reads them itself.
    fn window_captures(&self) -> bool {
        window_captures(self.input_reader())
    }

    /// Whether the reader registers new bindings beside its own before a
    /// save writes them, and takes them in place of its own after
    /// ([`ReaderCommand::Propose`]): where the system refuses a combination
    /// another program holds (Windows: M5 brief decision 9), so a refused
    /// one refuses the save and the old ones keep working. A reader of the
    /// keyboards that reports its triggers is one whose bindings the system
    /// registers. Elsewhere the reader starts again with what was saved.
    fn rebinds_in_place(&self) -> bool {
        self.reports_triggers() && self.input_reader() == InputReader::Devices
    }

    /// Whether a run started now could reach the window in front. On
    /// Windows, not while that window runs as administrator (or might),
    /// nor on the secure desktop: Windows drops what the program sends
    /// (M5 brief decision 7). A hotkey start is refused then. The default
    /// can always reach it.
    fn foreground_takes_input(&self) -> bool {
        true
    }

    /// Starts reading input for `reading`, ignoring the devices of `own`
    /// (none when it is `None`). The controller drops a reader of devices
    /// before it opens kept devices again, so no such reader runs while
    /// devices it does not know about exist.
    ///
    /// When a recording starts, the reader reads what every device holds
    /// and tells the recorder, so a key pressed while the recording was
    /// being started counts as held from the start.
    fn read_input(
        &mut self,
        own: Option<&Input<Self::Backend>>,
        reading: ReadInput,
    ) -> HotkeyReader;

    /// Now, on the clock input events are stamped with (the monotonic
    /// clock).
    fn event_clock(&self) -> Duration;

    /// The local date and time now, which names a new recording; `None`
    /// when it cannot be read.
    fn local_time(&self) -> Option<LocalTime>;

    /// Where recordings are saved; `None` when there is no data directory.
    fn recordings_dir(&self) -> Option<PathBuf>;

    /// The screen layout now, without waiting, or why it is not known. A
    /// platform that reports none has no Wayland display. The layout
    /// watcher's signal ([`Platform::watch_layout`]) or
    /// [`Message::LayoutChanged`] says when it, or the reason, changes.
    fn layout(&self) -> Result<Layout, NoScreens> {
        Err(NoScreens::NoDisplay)
    }

    /// Whether something reports the pointer's position to recordings now,
    /// or why nothing does; the layout watcher's signal says when that
    /// changes. A platform that reports none has no source.
    fn pointer(&self) -> Result<(), NoPointer> {
        Err(NoPointer::NoSource)
    }

    /// Whether the on-screen display can show on this desktop, or why it
    /// cannot; the layout watcher's signal says when that changes. A
    /// platform that reports none has no Wayland display.
    fn on_screen(&self) -> Result<(), NoOnScreen> {
        Err(NoOnScreen::NoDisplay)
    }

    /// Starts watching the screen layout; called once, when the controller
    /// starts. The watcher fires `changed` whenever [`Platform::layout`]
    /// changes, becomes unknown or is unknown for another reason, and
    /// whenever [`Platform::pointer`] or [`Platform::on_screen`] changes,
    /// and while a recording runs in `feed`'s slot it hands the recorder
    /// where the pointer is. It also shows what `views` says should show on
    /// the screen (O01's O1): it only reads them. It starts and stops
    /// nothing. The controller polls it beside everything else and drops it
    /// when it ends. The default watches nothing.
    fn watch_layout(
        &mut self,
        feed: RecordingFeed,
        views: watch::Receiver<View>,
        changed: LayoutSignal,
    ) -> LayoutWatch {
        let _ = (feed, views, changed);
        Box::pin(pending())
    }
}

/// What an input reader reads for, and where it says what it saw.
pub struct ReadInput {
    /// The hotkeys. A reader of the desktop's shortcuts asks the desktop for
    /// them at its first bind only.
    pub bindings: Bindings,
    /// Where hotkey events go.
    pub send: HotkeySender,
    /// Where what the devices do goes while a recording runs.
    pub feed: RecordingFeed,
    /// Capture this instead of matching `bindings`: a reader of the
    /// keyboards then reads every keyboard and fires no hotkey. Only a
    /// reader of the keyboards is ever started to capture.
    pub capture: Option<Capture>,
    /// What the controller asks of the reader while it runs.
    pub commands: ReaderCommands,
}

/// What a start will run once it begins.
enum Job {
    /// The clicker, with the settings of the moment it begins.
    Click,
    /// A recording, already read and checked.
    Play(Playing),
}

impl Job {
    /// What a notice names when this start does not happen.
    fn start(&self) -> Start {
        match self {
            Job::Click => Start::Clicking,
            Job::Play(_) => Start::Playback,
        }
    }

    /// The notice that it did not start, and why.
    fn refused(&self, why: Hindrance) -> Notice {
        Notice::Refused {
            start: self.start(),
            why,
        }
    }

    /// The hotkey that starts it.
    fn hotkey(&self, config: &Config) -> Binding {
        match self {
            Job::Click => config.hotkeys.toggle_clicking,
            Job::Play(_) => config.hotkeys.toggle_playback,
        }
    }

    /// The recording it plays, as the tray names it.
    fn playing(&self) -> Option<&Titled> {
        match self {
            Job::Click => None,
            Job::Play(playing) => Some(playing.label()),
        }
    }
}

/// The controller's mode. Only the controller changes it.
enum State<B: InputBackend> {
    Idle,
    /// A start from the tray, beginning at this deadline.
    Countdown(Instant, Job),
    /// A start from the hotkey, waiting for its modifiers to come up until
    /// this deadline.
    Release(Instant, Job),
    /// A start waiting for the devices to open.
    Opening(Job),
    Running(Running<B>),
    /// A recording from the tray starts at this deadline.
    RecordCountdown(Instant),
    /// Recording; it stops at its time limit, this deadline. Begun while
    /// the screens were not known, it keeps no positions to its end, for
    /// this reason.
    Recording(Instant, Option<NoScreens>),
}

/// A run as the controller polls it.
type RunFuture<B> = Pin<Box<dyn Future<Output = RunEnd<B>>>>;

/// A run, clicking or playing, and the signals that end it.
struct Running<B: InputBackend> {
    /// The recording it plays, as the tray names it; `None` when clicking.
    playing: Option<Titled>,
    /// The keys it presses by itself.
    keys: desktop::OwnKeys,
    /// The layout a playback moves to positions on; `None` when it moves
    /// by relative motion only, or clicks.
    positions: Option<Layout>,
    run: RunFuture<B>,
    stop: Option<oneshot::Sender<()>>,
    shutdown: Option<oneshot::Sender<()>>,
    /// Fires when the devices are lost without a write noticing.
    loss: InputLoss,
    /// Why the devices were lost, once `loss` fired.
    lost: Option<InputError>,
}

/// Whether the settings window captures hotkeys itself when the platform
/// does not say: never, since a reader of the keyboards captures, and the
/// desktop's shortcuts capture nothing.
pub(super) fn window_captures(reader: InputReader) -> bool {
    let _ = reader;
    false
}

/// Whether a platform's reader reports its triggers when the platform does
/// not say: only the desktop's shortcuts do.
pub(super) fn reports_triggers(reader: InputReader) -> bool {
    reader == InputReader::Desktop
}

impl<B: InputBackend> Running<B> {
    fn stop(&mut self) {
        fire(&mut self.stop);
    }

    /// Whether the run was told to stop.
    fn stopping(&self) -> bool {
        self.stop.is_none()
    }

    /// The hotkeys that stop it: its own, or any of them during playback.
    fn stops(&self) -> Vec<Action> {
        match self.playing {
            Some(_) => Action::ALL.to_vec(),
            None => vec![Action::ToggleClicking],
        }
    }

    /// Ends the run with the shutdown signal and waits for it to hand back
    /// what it held, released. The engine ends at once on the signal.
    async fn shut_down(mut self) -> RunEnd<B> {
        fire(&mut self.shutdown);
        self.run.await
    }
}

/// Fires a signal once; later calls do nothing.
fn fire(signal: &mut Option<oneshot::Sender<()>>) {
    if let Some(sender) = signal.take() {
        // The receiver is gone only when the run has already ended.
        let _ = sender.send(());
    }
}

/// A signal for the engine: fires when its sender fires, or is dropped.
async fn signal(receiver: oneshot::Receiver<()>) {
    // A dropped sender ends the run too; either way, it ends.
    let _ = receiver.await;
}

/// What woke the controller.
enum Wake<B: InputBackend> {
    Message(Message),
    RunEnded(RunEnd<B>),
    InputLost(InputError),
    Opened(Result<Input<B>, InputError>),
    Hotkey(HotkeyEvent),
    Window(settings::WindowEvent),
    Deadline,
    RecordingFull,
    LayoutChanged,
}

/// The daemon's controller. Build it with [`Controller::new`] and drive it
/// with [`Controller::run`].
pub struct Controller<P: Platform> {
    platform: P,
    /// What it runs with: the config at start, and of a later save what is
    /// in use yet (see [`settings`]).
    config: Config,
    config_error: Option<ConfigProblem>,
    /// The config file and the settings window.
    settings: settings::Settings,
    inbox: mpsc::UnboundedReceiver<Message>,
    view: watch::Sender<View>,
    state: State<P::Backend>,
    /// The devices while no run has them. `None` during a run, after
    /// opening them again failed, and between runs when they live per run.
    input: Option<Input<P::Backend>>,
    /// The devices being opened.
    opening: Option<OpenInput<P::Backend>>,
    /// Why the devices could not be opened again.
    input_error: Option<InputFailure>,
    hotkeys: HotkeySource,
    /// What the reader was last told to watch the keyboard for.
    watched: Watching,
    hotkey_status: Option<HotkeyStatus>,
    /// The screen layout's watcher.
    screen: LayoutSource,
    /// How many runs began and how often the layout changed: what a pick
    /// is checked against.
    since: crate::window::Since,
    /// The desktop's hotkeys, when it delivers them.
    desktop: Option<desktop::DesktopHotkeys>,
    /// Starts out unknown: a state not yet read is not "unlocked".
    blocked: Option<Blocked>,
    notice: Option<Notice>,
    /// A [`Message::Sleep`] handled but not yet reported.
    sleep_notice: Option<u64>,
    released_for_sleep: watch::Sender<u64>,
    rng: fastrand::Rng,
    /// The recording in progress, shared with the input reader.
    recording: RecordingSlot,
    /// When the tray menu last opened during the recording, on the event
    /// clock.
    menu_opened: Option<Duration>,
    /// The recordings, and the one the playback hotkey plays.
    shelf: Shelf,
}

impl<P: Platform> Controller<P> {
    /// A controller over `input`, the devices opened at start (`None` when
    /// they open for each run), and how to reach it.
    pub fn new(
        platform: P,
        input: Option<Input<P::Backend>>,
        config: Config,
        config_error: Option<ConfigProblem>,
    ) -> (Controller<P>, Links) {
        let (send, inbox) = mpsc::unbounded_channel();
        let (released_for_sleep, sleep_reports) = watch::channel(0);
        let desktop = Self::first_triggers(&platform);
        let reader = platform.input_reader();
        let hotkey =
            |action| desktop::shown_hotkey(config.hotkeys, desktop.as_ref(), reader, action);
        let (view, shown) = watch::channel(View {
            activity: Activity::Idle,
            routes: routes(&platform),
            settings: config.clicker,
            hotkey: hotkey(Action::ToggleClicking),
            record_hotkey: hotkey(Action::ToggleRecording),
            no_recording: recording::no_recording(platform.input_reader(), None),
            play_hotkey: hotkey(Action::TogglePlayback),
            playback: config.playback,
            on_screen: config.on_screen,
            recordings: Arc::from([]),
            current: None,
            playing: None,
            notice: None,
            problems: Vec::new(),
        });
        let controller = Controller {
            platform,
            settings: settings::Settings::new(config.clone()),
            config,
            config_error,
            inbox,
            view,
            state: State::Idle,
            input,
            opening: None,
            input_error: None,
            hotkeys: HotkeySource::none(),
            watched: Watching::default(),
            hotkey_status: None,
            screen: LayoutSource::default(),
            since: crate::window::Since::default(),
            desktop,
            blocked: Some(Blocked::Unknown("not read yet".to_owned().into())),
            notice: None,
            sleep_notice: None,
            released_for_sleep,
            rng: fastrand::Rng::new(),
            recording: RecordingSlot::new(),
            menu_opened: None,
            shelf: Shelf::default(),
        };
        let links = Links {
            send,
            view: shown,
            released_for_sleep: sleep_reports,
        };
        (controller, links)
    }

    /// Shows `err` as a problem until the devices open: what a check at
    /// start found, before any open.
    pub fn report_input_problem(&mut self, err: &InputError) {
        self.input_error = Some(InputFailure::from(err));
    }

    /// Runs until [`Message::Quit`], or until every sender of the inbox is
    /// gone. A run still going then ends with the shutdown signal and is
    /// waited for, so nothing stays pressed; a recording is stopped and
    /// saved. It starts by removing what crashed saves left.
    pub async fn run(mut self) {
        self.remove_stale_temps();
        self.list_recordings();
        self.start_layout_watch();
        self.start_reader();
        loop {
            self.relist_when_due();
            self.end_save_unless_idle();
            self.tell_reader();
            self.publish();
            let wake = self.next_wake().await;
            if !self.handle(wake) {
                break;
            }
            self.finish_stopped_run().await;
            self.report_sleep();
        }
        self.stop_recording(None);
        if let State::Running(running) = mem::replace(&mut self.state, State::Idle) {
            drop(running.shut_down().await);
        }
    }

    /// The next thing to handle. Branches are tried in order, so what was
    /// asked for comes before what it would prevent: a queued Stop or lock
    /// before the hotkey events, the run's next action and the deadlines;
    /// hotkey events (a stop) and the screen layout before the run. The
    /// layout watcher reads what its sources reported and fires its signal
    /// in the same poll, so a change already received stops a playback
    /// using positions before its next event. The watcher is busy only while a
    /// recording moves the pointer, when nothing plays, and drains far
    /// faster than reports come. The reader goes last: kept busy by a flood
    /// of key events, it spends tokio's budget, and anything polled after it
    /// would wait. Everything else is cheap to poll. A settings window cannot
    /// flood: its requests come through a bounded queue that a task on this
    /// thread fills only while the controller waits, after it polled every
    /// branch. (A due timer and a queued message cannot be made ready in one
    /// poll on the paused clock, so the tests pin the reader's place and the
    /// outcomes, not every tie.)
    async fn next_wake(&mut self) -> Wake<P::Backend> {
        let deadline = self.next_deadline();
        let Controller {
            inbox,
            state,
            hotkeys,
            opening,
            recording,
            screen,
            settings,
            ..
        } = self;
        tokio::select! {
            biased;
            message = inbox.recv() => Wake::Message(message.unwrap_or(Message::Quit)),
            event = hotkeys::received(&mut hotkeys.events) => Wake::Hotkey(event),
            event = settings::next_event(settings) => Wake::Window(event),
            never = hotkeys::drive(&mut screen.watch) => match never {},
            () = screen.signal.fired() => Wake::LayoutChanged,
            wake = run_wake(state) => wake,
            opened = open_end(opening) => Wake::Opened(opened),
            () = sleep_until_some(deadline) => Wake::Deadline,
            () = recording.filled() => Wake::RecordingFull,
            never = hotkeys::drive(&mut hotkeys.reader) => match never {},
        }
    }

    /// Reports a sleep notice once its stop is done: by now any run it
    /// stopped has ended and let go of everything.
    fn report_sleep(&mut self) {
        if let Some(notice) = self.sleep_notice.take() {
            self.released_for_sleep.send_replace(notice);
        }
    }

    /// A run told to stop ends at once (the engine's contract), so it is
    /// waited for right here: a stopped run never waits behind other work,
    /// and no other state sees a run that is still stopping.
    async fn finish_stopped_run(&mut self) {
        let (end, lost) = match &mut self.state {
            State::Running(running) if running.stopping() => {
                ((&mut running.run).await, running.lost.take())
            }
            _ => return,
        };
        self.run_ended(end, lost);
    }

    /// Handles one wake; `false` when the controller should end.
    fn handle(&mut self, wake: Wake<P::Backend>) -> bool {
        match wake {
            Wake::Message(message) => return self.message(message),
            Wake::RunEnded(end) => self.run_ended(end, None),
            Wake::InputLost(err) => self.devices_lost(err),
            Wake::Opened(opened) => self.opened(opened),
            Wake::Hotkey(event) => self.hotkey(event),
            Wake::Window(event) => self.window_event(event),
            Wake::Deadline => self.deadline(),
            Wake::RecordingFull => self.recording_full(),
            Wake::LayoutChanged => self.layout_changed(),
        }
        true
    }

    /// Handles one message; `false` for [`Message::Quit`].
    fn message(&mut self, message: Message) -> bool {
        // Before anything it may start: a capture's end starts the reader
        // again, which must know the devices while they are still here.
        if capture::ends_capture(&message) {
            self.end_capture(Outcome::CaptureEnded(CaptureEnd::Interrupted));
        }
        match message {
            Message::Start => self.start_from_tray(),
            Message::Stop => self.stop_run(),
            Message::Play(file) => self.play_from_tray(&file),
            Message::Record => self.record_from_tray(),
            Message::StopRecording => self.stop_recording_from_tray(),
            Message::MenuOpened => {
                self.menu_opened();
                self.list_recordings_while_idle();
            }
            Message::Session(blocked) => self.session(blocked),
            Message::LockRequested => self.stop(Some(Stop::Blocked(Blocked::Locked))),
            Message::Sleep(notice) => {
                self.session(Some(Blocked::Sleeping));
                self.sleep_notice = Some(notice);
            }
            Message::LayoutChanged => self.layout_changed(),
            Message::Quit => return false,
        }
        true
    }

    fn hotkey(&mut self, event: HotkeyEvent) {
        match event {
            // Right after the desktop's shortcuts came back, a hotkey is the
            // echo of the program's own keys.
            HotkeyEvent::Fired(_) if self.in_echo_window() => {}
            // Any hotkey stops playback, or a start of it, and does nothing
            // else.
            HotkeyEvent::Fired(_) if self.playing().is_some() => self.stop(None),
            HotkeyEvent::Fired(Action::ToggleClicking) => self.toggle(),
            HotkeyEvent::Fired(Action::ToggleRecording) => self.toggle_recording(),
            HotkeyEvent::Fired(Action::TogglePlayback) => self.toggle_playback(),
            HotkeyEvent::ModifiersReleased => self.released(),
            HotkeyEvent::ReleaseLost => self.release_lost(),
            HotkeyEvent::Status(status) => self.hotkey_status_changed(status),
            HotkeyEvent::Triggers(triggers) => self.triggers_changed(triggers),
            HotkeyEvent::Captured(captured) => self.captured(captured),
            HotkeyEvent::RecordingLost { recording, why } => {
                if self.recording.generation() == recording {
                    self.stop_recording(Some(Stop::InputLost(why)));
                }
            }
            HotkeyEvent::Configured { operation, result } => self.configured(operation, result),
            HotkeyEvent::Reserved { operation, refused } => self.reserved(operation, refused),
        }
    }

    /// The recording that plays or is about to, as the tray names it.
    fn playing(&self) -> Option<&Titled> {
        match &self.state {
            State::Countdown(_, job) | State::Release(_, job) | State::Opening(job) => {
                job.playing()
            }
            State::Running(running) => running.playing.as_ref(),
            State::Idle | State::RecordCountdown(_) | State::Recording(..) => None,
        }
    }

    /// Takes what a pending start would run, leaving the controller idle;
    /// `None`, and no change, when no start is pending.
    fn take_start(&mut self) -> Option<Job> {
        match mem::replace(&mut self.state, State::Idle) {
            State::Countdown(_, job) | State::Release(_, job) | State::Opening(job) => Some(job),
            other => {
                self.state = other;
                None
            }
        }
    }

    /// The modifiers came up: a pending hotkey start begins, unless its wait
    /// ran out first. A late controller can see the release and the deadline
    /// at once; the release is handled first, so it checks the time itself.
    fn released(&mut self) {
        let State::Release(deadline, _) = self.state else {
            return;
        };
        if Instant::now() >= deadline {
            self.release_expired();
        } else if let Some(job) = self.take_start() {
            // The window in front may have changed during the wait.
            if self.foreground_allows(job.start()) {
                self.begin_run(job);
            }
        }
    }

    /// The wait for the modifiers ran out: clicking does not start, since
    /// its clicks would be Ctrl+clicks for as long as the key stays down;
    /// playback starts anyway and says so.
    fn release_expired(&mut self) {
        let State::Release(..) = self.state else {
            return;
        };
        match self.take_start() {
            Some(Job::Play(playing)) => {
                if self.foreground_allows(Start::Playback) {
                    self.begin_run(Job::Play(playing.modifier_held()));
                }
            }
            Some(job @ Job::Click) => {
                let seconds = RELEASE_WAIT.as_secs();
                self.notice = Some(job.refused(Hindrance::HeldTooLong { seconds }));
            }
            None => {}
        }
    }

    /// Whether the modifiers came up can no longer be known, so the start
    /// waiting for them does not happen.
    fn release_lost(&mut self) {
        let State::Release(_, job) = &self.state else {
            return;
        };
        let hotkey = job.hotkey(&self.config);
        self.cancel_release(Hindrance::ReleaseLost(hotkey));
    }

    fn hotkey_status_changed(&mut self, status: HotkeyStatus) {
        let unavailable = matches!(status, HotkeyStatus::Unavailable(_));
        self.desktop_status_changed(&status);
        if let HotkeyStatus::Unavailable(why @ Unavailable::WatchFailed(_)) = &status {
            self.input_lost(why);
        }
        let ended = status.clone();
        self.hotkey_status = Some(status);
        if unavailable {
            self.cancel_release(Hindrance::HotkeysStopped);
        }
        // Last: it starts the reader again, which reports anew.
        self.pending_status(&ended);
    }

    /// The clicking hotkey: starts after its modifiers come up, cancels a
    /// start, or stops a run.
    fn toggle(&mut self) {
        match &mut self.state {
            State::Idle => {
                if self.may_start_from_hotkey()
                    && let Some(deadline) = Instant::now().checked_add(RELEASE_WAIT)
                {
                    self.state = State::Release(deadline, Job::Click);
                }
            }
            State::Countdown(..) | State::Release(..) | State::Opening(_) => self.cancel_start(),
            State::Running(running) => running.stop(),
            // Other hotkeys do nothing while recording.
            State::RecordCountdown(_) | State::Recording(..) => {}
        }
    }

    fn start_from_tray(&mut self) {
        if !matches!(self.state, State::Idle) || !self.may_start() {
            return;
        }
        self.start_after_the_tray_delay(Job::Click);
    }

    /// Begins `job` once the tray countdown is over, or at once when there
    /// is none.
    fn start_after_the_tray_delay(&mut self, job: Job) {
        let delay = self.config.tray_start_delay;
        if delay.is_zero() {
            self.begin_run(job);
        } else if let Some(deadline) = Instant::now().checked_add(delay) {
            // The config caps the delay at an hour, so the deadline exists.
            self.state = State::Countdown(deadline, job);
        }
    }

    /// The tray's Stop clicking and Stop playing: stops a run or cancels
    /// its start; nothing else.
    fn stop_run(&mut self) {
        if matches!(
            self.state,
            State::Countdown(..) | State::Release(..) | State::Opening(_) | State::Running(_)
        ) {
            self.stop(None);
        }
    }

    /// Stops a run, a recording (saving it) or a start, and says why when
    /// `why` is given.
    fn stop(&mut self, why: Option<Stop>) {
        match &mut self.state {
            State::Idle => return,
            State::Countdown(..) | State::Release(..) | State::Opening(_) => self.cancel_start(),
            State::RecordCountdown(_) => self.state = State::Idle,
            State::Running(running) => running.stop(),
            State::Recording(..) => return self.stop_recording(why),
        }
        if let Some(why) = why {
            self.notice = Some(Notice::Stopped(why));
        }
    }

    /// Cancels a start that has not begun. An open made for it alone is
    /// dropped, which closes what it opened so far (a permission dialog
    /// included); kept devices go on opening.
    fn cancel_start(&mut self) {
        self.state = State::Idle;
        if P::LIFETIME == InputLifetime::PerRun {
            self.opening = None;
        }
    }

    /// Cancels a start waiting for the modifiers, saying `why` it did not
    /// start.
    fn cancel_release(&mut self, why: Hindrance) {
        if let State::Release(_, job) = &self.state {
            self.notice = Some(job.refused(why));
            self.state = State::Idle;
        }
    }

    fn session(&mut self, blocked: Option<Blocked>) {
        if let Some(reason) = &blocked {
            self.stop(Some(Stop::Blocked(reason.clone())));
        }
        self.blocked = blocked;
    }

    /// Whether a start from a hotkey may begin with the window now in
    /// front; says why not when it may not. A start from the tray is not
    /// asked: the taskbar is in front when it is chosen.
    fn foreground_allows(&mut self, start: Start) -> bool {
        if self.platform.foreground_takes_input() {
            return true;
        }
        self.notice = Some(Notice::Refused {
            start,
            why: Hindrance::Elevated,
        });
        false
    }

    /// Whether clicking may start from its hotkey; says why not when it
    /// may not.
    fn may_start_from_hotkey(&mut self) -> bool {
        self.may_start() && self.foreground_allows(Start::Clicking)
    }

    /// Whether a start may begin; says why not when it may not.
    fn may_start(&mut self) -> bool {
        self.session_allows(Start::Clicking) && self.keys_allow() && self.screens_allow()
    }

    /// Whether the session lets anything start; when it does not, the
    /// notice says why `start` did not happen.
    fn session_allows(&mut self, start: Start) -> bool {
        match &self.blocked {
            Some(reason) => {
                let why = Hindrance::Blocked(reason.clone());
                self.notice = Some(Notice::Refused { start, why });
                false
            }
            None => true,
        }
    }

    fn deadline(&mut self) {
        self.pending_expired();
        let now = Instant::now();
        match self.state {
            State::Countdown(deadline, _) if now >= deadline => {
                if let Some(job) = self.take_start() {
                    self.begin_run(job);
                }
            }
            // The settings window's deadlines wake the controller too.
            State::Release(deadline, _) if now >= deadline => self.release_expired(),
            State::RecordCountdown(deadline) if now >= deadline => self.begin_recording(None),
            State::Recording(limit, _) if now >= limit => self.recording_limit_reached(),
            // A second of a countdown passed; the view shows it.
            _ => {}
        }
    }

    /// The next time the controller must wake by itself: the end of a wait,
    /// the next whole second of a countdown, or a recording's time limit.
    fn next_deadline(&self) -> Option<Instant> {
        let state = match self.state {
            State::Countdown(deadline, _) | State::RecordCountdown(deadline) => {
                Some(next_second(deadline, Instant::now()))
            }
            State::Release(deadline, _) | State::Recording(deadline, _) => Some(deadline),
            State::Idle | State::Opening(_) | State::Running(_) => None,
        };
        // What the settings window waits on ends by its own deadline,
        // whatever else goes on.
        state.into_iter().chain(self.settings.deadline()).min()
    }

    /// Starts `job`, or waits for the devices to open first when no devices
    /// are open.
    fn begin_run(&mut self, job: Job) {
        match self.input.take() {
            Some(input) => self.run_with(input, job),
            None => {
                self.state = State::Opening(job);
                if self.opening.is_none() {
                    self.open();
                }
            }
        }
    }

    fn run_with(&mut self, input: Input<P::Backend>, job: Job) {
        self.since.runs = self.since.runs.wrapping_add(1);
        let loss = self.platform.input_lost(&input);
        let (stop, stop_signal) = oneshot::channel();
        let (shutdown, shutdown_signal) = oneshot::channel();
        let signals = Signals {
            stop: signal(stop_signal),
            shutdown: signal(shutdown_signal),
        };
        let layout = self.platform.layout().ok();
        let screens = Screens {
            layout: layout.as_ref(),
            system: self.platform.system(),
        };
        self.notice = match &job {
            Job::Click => None,
            Job::Play(playing) => playing.start_notice(screens),
        };
        let playing = job.playing().cloned();
        let keys = job.own_keys(&self.config);
        let (run, positions): (RunFuture<P::Backend>, _) = match job {
            Job::Click => {
                let settings = self.config.clicker;
                let rng = self.rng.fork();
                let run = Box::pin(async move { run(input, &settings, rng, signals).await });
                (run, None)
            }
            Job::Play(playing) => playing.run(input, screens, signals),
        };
        self.state = State::Running(Running {
            playing,
            keys,
            positions,
            run,
            stop: Some(stop),
            shutdown: Some(shutdown),
            loss,
            lost: None,
        });
    }

    /// The devices stopped working under a run: it stops at once, and its
    /// end reports why.
    fn devices_lost(&mut self, err: InputError) {
        if let State::Running(running) = &mut self.state {
            running.lost = Some(err);
            running.stop();
        }
    }

    /// `lost` says why the devices were lost under the run, if they were.
    fn run_ended(&mut self, end: RunEnd<P::Backend>, lost: Option<InputError>) {
        let playing = match mem::replace(&mut self.state, State::Idle) {
            State::Running(running) => running.playing,
            _ => None,
        };
        let devices_lost = lost.is_some();
        match (lost, end.result) {
            (Some(err), _) | (None, Err(err)) => {
                self.notice = Some(Notice::RunFailed {
                    playback: playing.is_some(),
                    why: InputFailure::from(&err),
                });
            }
            (None, Ok(Ended::Finished)) => self.notice = Some(Notice::Finished(playing)),
            (None, Ok(Ended::Stopped | Ended::ShutDown)) => {}
        }
        // Lost devices are closed, and so are devices that live per run.
        let kept = end
            .input
            .filter(|_| !devices_lost && P::LIFETIME == InputLifetime::Kept);
        match kept {
            Some(input) => self.input = Some(input),
            None if P::LIFETIME == InputLifetime::Kept => self.open(),
            None => {}
        }
    }

    /// Starts opening the devices. Kept devices are visible to a reader of
    /// devices, so it stops first (it would read them as keyboards) and
    /// starts again once the open has ended.
    fn open(&mut self) {
        if self.reader_restarts() {
            self.hotkeys = HotkeySource::none();
        }
        self.opening = Some(self.platform.open_input());
    }

    /// An open ended: a start waiting for it begins, or says why it cannot.
    fn opened(&mut self, opened: Result<Input<P::Backend>, InputError>) {
        self.opening = None;
        let waiting = match self.state {
            State::Opening(_) => self.take_start(),
            _ => None,
        };
        self.keep_opened(opened, waiting.as_ref());
        if self.reader_restarts() {
            self.start_reader();
        }
        if let Some(job) = waiting
            && let Some(input) = self.input.take()
        {
            self.run_with(input, job);
        }
    }

    /// Keeps what an open gave, or says why it failed. `waiting` is the
    /// start that waits for the devices; per-run devices with none waiting
    /// close again at once.
    fn keep_opened(
        &mut self,
        opened: Result<Input<P::Backend>, InputError>,
        waiting: Option<&Job>,
    ) {
        let kept = P::LIFETIME == InputLifetime::Kept;
        match opened {
            Ok(input) => {
                self.input_error = None;
                if waiting.is_some() || kept {
                    self.input = Some(input);
                }
            }
            Err(err) => {
                let why = InputFailure::from(&err);
                if let Some(job) = waiting {
                    self.notice = Some(job.refused(Hindrance::Input(why.clone())));
                }
                if kept {
                    self.input_error = Some(why);
                }
            }
        }
    }

    /// Starts the platform's layout watcher, with a feed of its own.
    fn start_layout_watch(&mut self) {
        let Controller {
            platform,
            recording,
            screen,
            view,
            ..
        } = self;
        let feed = recording.feed();
        let views = view.subscribe();
        screen.start(|changed| platform.watch_layout(feed, views, changed));
    }

    fn start_reader(&mut self) {
        let Controller {
            platform,
            input,
            recording,
            config,
            settings,
            ..
        } = self;
        let feed = recording.feed();
        let bindings = config.hotkeys;
        let capture = settings.capturing();
        self.hotkeys = HotkeySource::start(|send, commands| {
            let reading = ReadInput {
                bindings,
                send,
                feed,
                capture,
                commands,
            };
            platform.read_input(input.as_ref(), reading)
        });
        self.hotkey_status = None;
        // A new reader watches for nothing until told.
        self.watched = Watching::default();
    }

    /// What the keyboard needs watching for now: the hotkey's modifiers
    /// while a start waits for them, the hotkeys that stop the run that is
    /// going, until it is told to stop, and the recording hotkey while a
    /// recording runs, so a game that turns hotkeys off cannot keep it out
    /// (#142).
    fn watching(&self) -> Watching {
        match &self.state {
            State::Release(..) => Watching {
                release: true,
                stops: Vec::new(),
            },
            State::Running(running) if !running.stopping() => Watching {
                release: false,
                stops: running.stops(),
            },
            State::Recording(..) => Watching {
                release: false,
                stops: vec![Action::ToggleRecording],
            },
            _ => Watching::default(),
        }
    }

    /// Tells the reader what to watch the keyboard for, when that changed:
    /// the one place it is told, so every way out of a wait or a run ends
    /// what was watched for it.
    fn tell_reader(&mut self) {
        let watching = self.watching();
        if watching != self.watched {
            self.hotkeys.command(ReaderCommand::Watch(watching.clone()));
            self.watched = watching;
        }
    }

    fn publish(&self) {
        let view = View {
            activity: self.activity(),
            routes: routes(&self.platform),
            settings: self.config.clicker,
            hotkey: self.shown_hotkey(Action::ToggleClicking),
            record_hotkey: self.shown_hotkey(Action::ToggleRecording),
            no_recording: self.no_recording(),
            play_hotkey: self.shown_hotkey(Action::TogglePlayback),
            playback: self.config.playback,
            on_screen: self.config.on_screen,
            recordings: Arc::clone(&self.shelf.listed),
            current: self.shelf.shown_current(),
            playing: self.playing().cloned(),
            notice: self.notice.clone(),
            problems: self.problems(),
        };
        self.view.send_if_modified(|shown| {
            let changed = *shown != view;
            if changed {
                *shown = view;
            }
            changed
        });
        self.publish_window();
    }

    fn activity(&self) -> Activity {
        let playing = self.playing().is_some();
        let either = |clicking, playback| if playing { playback } else { clicking };
        match self.state {
            State::Idle => Activity::Idle,
            State::Countdown(deadline, _) => {
                let seconds = whole_seconds(deadline.saturating_duration_since(Instant::now()));
                either(Activity::StartingIn(seconds), Activity::PlayingIn(seconds))
            }
            State::Release(..) => {
                either(Activity::WaitingForRelease, Activity::PlayWaitingForRelease)
            }
            State::Opening(_) => either(Activity::Opening, Activity::PlayOpening),
            State::Running(_) => either(Activity::Clicking, Activity::Playing),
            State::RecordCountdown(deadline) => Activity::RecordingIn(whole_seconds(
                deadline.saturating_duration_since(Instant::now()),
            )),
            State::Recording(..) => Activity::Recording,
        }
    }

    /// Why the on-screen display cannot show, while any of its parts is
    /// switched on: with all off, nothing would show anyway.
    fn no_on_screen(&self) -> Option<NoOnScreen> {
        if !self.config.on_screen.any() {
            return None;
        }
        self.platform.on_screen().err()
    }

    fn problems(&self) -> Vec<Problem> {
        let hotkeys = match &self.hotkey_status {
            Some(HotkeyStatus::Unavailable(why)) => Some(Problem::Hotkeys(why.clone())),
            Some(HotkeyStatus::Refused(refused)) => Some(Problem::HotkeysRefused(refused.clone())),
            _ => None,
        };
        [
            self.config_error.clone().map(Problem::Config),
            hotkeys,
            self.blocked.clone().map(Problem::Blocked),
            self.input_error.clone().map(Problem::Input),
            self.shelf.error.clone().map(Problem::Unlisted),
            self.shelf.current_error.clone(),
            self.no_positions().map(Problem::NoPositions),
            self.no_on_screen().map(Problem::NoOnScreen),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// The end of the run, or else the loss of its devices once the
/// run's own writes have not reported it; never resolves while nothing runs.
fn run_wake<B: InputBackend>(state: &mut State<B>) -> impl Future<Output = Wake<B>> + '_ {
    poll_fn(move |cx| {
        let State::Running(running) = state else {
            return Poll::Pending;
        };
        if let Poll::Ready(end) = running.run.as_mut().poll(cx) {
            return Poll::Ready(Wake::RunEnded(end));
        }
        if running.lost.is_none() {
            return running.loss.as_mut().poll(cx).map(Wake::InputLost);
        }
        Poll::Pending
    })
}

/// The routes `platform` takes.
fn routes<P: Platform>(platform: &P) -> Routes {
    Routes {
        output: P::OUTPUT,
        hotkeys: platform.input_reader().into(),
    }
}

/// The end of the open in flight; never resolves while none is.
fn open_end<B: InputBackend>(
    opening: &mut Option<OpenInput<B>>,
) -> impl Future<Output = Result<Input<B>, InputError>> + '_ {
    poll_fn(move |cx| match opening {
        Some(open) => open.as_mut().poll(cx),
        None => Poll::Pending,
    })
}

async fn sleep_until_some(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => pending().await,
    }
}

/// Whole seconds in `left`, rounded up.
fn whole_seconds(left: Duration) -> u64 {
    left.as_secs()
        .saturating_add(u64::from(left.subsec_nanos() > 0))
}

/// When the countdown to `deadline` next shows one second less: the next
/// whole second before `deadline`, or `deadline` itself in the last second.
fn next_second(deadline: Instant, now: Instant) -> Instant {
    let shown = whole_seconds(deadline.saturating_duration_since(now));
    let after = Duration::from_secs(shown.saturating_sub(1));
    deadline.checked_sub(after).unwrap_or(deadline)
}

#[cfg(test)]
mod tests;
