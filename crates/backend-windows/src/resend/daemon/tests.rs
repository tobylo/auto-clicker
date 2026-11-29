use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use auto_clicker_core::input::fake::{Call, FakeBackend, FakeLog};
use auto_clicker_core::input::{
    AbsolutePosition, Button, Held, Input, InputError, Key, PressState, RunTimer, TokioTimer,
};

use super::*;
use crate::delivery::Context;
use crate::resend::wait::hooked_here;
use crate::watched::Watched;

const OPEN: Context = Context {
    connected: true,
    desktop_has_input: true,
    foreground: 7,
    foreground_allowed: true,
};
const ELEVATED: Context = Context {
    foreground_allowed: false,
    ..OPEN
};

/// How long a test waits for what the pass does by itself.
const SOON: Duration = Duration::from_secs(10);
/// The bound on a stop: the waits it ends have no deadline at all.
const STOPS: Duration = Duration::from_millis(500);

fn w() -> Held {
    Held::Key(Key::new(17).unwrap())
}

fn a() -> Held {
    Held::Key(Key::new(30).unwrap())
}

/// What is in front: open while `open` is set, elevated otherwise. Each
/// question tells the test whether the pass's hooks were on.
struct Front {
    open: Arc<AtomicBool>,
    asked: mpsc::Sender<bool>,
}

impl Probe for Front {
    fn context(&mut self) -> Context {
        let _ = self.asked.send(hooked_here());
        if self.open.load(Ordering::Acquire) {
            OPEN
        } else {
            ELEVATED
        }
    }
}

/// A pass over a table of its own, sending through a fake output; the
/// table, whether the desktop is open, the questions asked, and what was
/// sent.
struct Running {
    pass: Pass,
    table: Arc<Table>,
    open: Arc<AtomicBool>,
    asked: mpsc::Receiver<bool>,
    log: FakeLog,
}

fn running(open: bool) -> Running {
    let table = Arc::new(Table::private());
    let open = Arc::new(AtomicBool::new(open));
    let (asks, asked) = mpsc::channel();
    let (output, log) = FakeBackend::new();
    let front = Front {
        open: Arc::clone(&open),
        asked: asks,
    };
    let pass = Pass::spawn_with(Arc::clone(&table), move || Via {
        output,
        probe: front,
    })
    .unwrap();
    Running {
        pass,
        table,
        open,
        asked,
        log,
    }
}

impl Running {
    /// A run's release of `item` that may not have arrived, as
    /// [`Watched`] makes it.
    fn missed(&self, item: Held) {
        self.table.press(item);
        assert!(self.table.missed(item));
        self.pass.wake().set();
    }

    /// Waits until nothing is owed, at most [`SOON`].
    fn delivered(&self) {
        let deadline = Instant::now() + SOON;
        while !self.table.owed().is_empty() || self.table.copy().iter().any(|&byte| byte != 0) {
            assert!(
                Instant::now() < deadline,
                "still owed: {:?}",
                self.table.owed()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn ups(&self) -> Vec<Call> {
        self.log
            .calls()
            .into_iter()
            .filter(|call| matches!(call, Call::Key(_, PressState::Up)))
            .collect()
    }
}

fn up(item: Held) -> Call {
    match item {
        Held::Key(key) => Call::Key(key, PressState::Up),
        Held::Button(button) => Call::Button(button, PressState::Up),
    }
}

#[test]
fn a_miss_wakes_a_pass_that_delivers_it_with_the_hooks_on() {
    let running = running(true);
    running.missed(w());
    running.delivered();
    assert_eq!(running.ups(), [up(w())]);
    let hooked: Vec<bool> = running.asked.try_iter().collect();
    assert!(
        !hooked.is_empty() && hooked.iter().all(|&on| on),
        "{hooked:?}"
    );
    assert!(running.pass.stop(SOON));
}

#[test]
fn a_wake_with_nothing_owed_asks_and_sends_nothing() {
    let running = running(true);
    // An unlock with nothing owed, and a hold the run still has: the pass
    // wakes, finds nothing owed, and sleeps again without its hooks.
    running.pass.wake().set();
    running.table.press(w());
    running.pass.wake().set();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(running.asked.try_iter().count(), 0);
    assert_eq!(running.log.calls(), []);
    // Still awake to what comes next.
    running.table.delivered(w());
    running.missed(a());
    running.delivered();
    assert_eq!(running.ups(), [up(a())]);
    assert!(running.pass.stop(SOON));
}

#[test]
fn a_miss_while_the_pass_waits_on_events_is_sent_in_that_wait() {
    let running = running(false);
    running.missed(w());
    // The first pass found the elevated window in front: it waits for an
    // event, hooked, with no timed try due.
    assert!(running.asked.recv_timeout(SOON).unwrap());
    running.open.store(true, Ordering::Release);
    // The run misses another release: its wake alone calls for the pass,
    // which sends both now that they can arrive.
    running.missed(a());
    running.delivered();
    let ups = running.ups();
    assert!(ups.contains(&up(w())) && ups.contains(&up(a())), "{ups:?}");
    assert!(running.pass.stop(SOON));
}

#[test]
fn a_stop_ends_the_idle_wait_at_once() {
    let running = running(true);
    let stopping = Instant::now();
    assert!(running.pass.stop(STOPS));
    assert!(stopping.elapsed() < STOPS, "took {:?}", stopping.elapsed());
}

#[test]
fn a_stop_ends_the_wait_on_events_at_once_and_leaves_the_release_owed() {
    let running = running(false);
    running.missed(w());
    assert!(running.asked.recv_timeout(SOON).unwrap());
    let stopping = Instant::now();
    assert!(running.pass.stop(STOPS));
    assert!(stopping.elapsed() < STOPS, "took {:?}", stopping.elapsed());
    // Owed still, for the watchdog to send.
    assert_eq!(running.table.owed(), [w()]);
    assert_eq!(running.log.calls(), []);
}

#[test]
fn outliving_the_watchdog_with_nothing_owed_says_so_and_ends() {
    let mut running = running(true);
    assert_eq!(
        running.pass.outlive_watchdog(SOON),
        Outliving::Nothing,
        "nothing was owed"
    );
    let joining = Instant::now();
    running.pass.join();
    assert!(joining.elapsed() < SOON);
}

/// Output that holds a release of `slow` up until the test lets it go,
/// telling the test once it is held up.
struct Slow {
    slow: Held,
    held_up: mpsc::Sender<()>,
    go: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl InputBackend for Slow {
    fn button(&mut self, _: Button, _: PressState) -> Result<(), InputError> {
        Ok(())
    }
    fn key(&mut self, key: Key, state: PressState) -> Result<(), InputError> {
        if Held::Key(key) == self.slow && state == PressState::Up {
            let _ = self.held_up.send(());
            let _ = self.go.lock().unwrap().recv_timeout(SOON);
        }
        Ok(())
    }
    fn move_relative(&mut self, _: i32, _: i32) -> Result<(), InputError> {
        Ok(())
    }
    fn move_absolute(&mut self, _: AbsolutePosition) -> Result<(), InputError> {
        Ok(())
    }
    fn scroll(&mut self, _: i32) -> Result<(), InputError> {
        Ok(())
    }
    fn run_timer(&mut self) -> Result<Box<dyn RunTimer>, InputError> {
        Ok(Box::new(TokioTimer::default()))
    }
}

/// The desktop as open.
struct Open;

impl Probe for Open {
    fn context(&mut self) -> Context {
        OPEN
    }
}

/// The desktop with the elevated window in front.
struct Elevated;

impl Probe for Elevated {
    fn context(&mut self) -> Context {
        ELEVATED
    }
}

#[test]
fn a_runs_press_and_release_never_wait_on_a_pass_and_its_press_wins() {
    let table = Arc::new(Table::private());
    let (held_up, is_held_up) = mpsc::channel();
    let (go, gone) = mpsc::channel();
    let gone = Arc::new(Mutex::new(gone));
    let pass = Pass::spawn_with(Arc::clone(&table), move || Via {
        output: Slow {
            slow: w(),
            held_up,
            go: gone,
        },
        probe: Open,
    })
    .unwrap();
    let wake = pass.wake();
    let (output, _) = FakeBackend::new();
    let mut run = Input::new(Watched::over(
        output,
        Elevated,
        Arc::clone(&table),
        Arc::clone(&wake),
    ));
    // W's release was missed; the pass claimed it and is held up sending.
    run.press_key(Key::new(17).unwrap()).unwrap();
    run.release_key(Key::new(17).unwrap()).unwrap();
    is_held_up.recv_timeout(SOON).unwrap();
    // Meanwhile the run presses W again and misses A's release: neither
    // waits on the pass, which is held up for up to ten seconds.
    let pressing = Instant::now();
    run.press_key(Key::new(17).unwrap()).unwrap();
    run.press_key(Key::new(30).unwrap()).unwrap();
    run.release_key(Key::new(30).unwrap()).unwrap();
    assert!(pressing.elapsed() < STOPS, "took {:?}", pressing.elapsed());
    go.send(()).unwrap();
    // The run's press won: W is the run's, and the pass let it go; A, owed,
    // is the pass's, and goes once it is sent.
    let deadline = Instant::now() + SOON;
    while table.owes(a()) {
        assert!(Instant::now() < deadline, "A still owed");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(table.owes(w()) && table.owed().is_empty());
    assert!(run.is_held(w()));
    assert!(pass.stop(SOON));
}
