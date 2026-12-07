//! The Swedish as written: one message of each family, and the tooltip
//! lines.

use auto_clicker_core::controller::{Blocked, NoRecording, Routes};
use auto_clicker_core::hotkeys::{Binding, NotRegistered, Refusal, Unavailable, Unregistered};
use auto_clicker_core::input::Key;
use auto_clicker_core::message::{
    ConfigProblem, Hindrance, InputFailure, Notice, PlayStart, PointScreens, Problem, Quoted,
    SaveFailure, Saving, Start, Stop,
};
use auto_clicker_core::playback::Fallback;

use super::super::{details, notice, problem};
use super::samples::*;
use super::view;
use crate::tray_text::Language;
use auto_clicker_core::controller::Activity;

#[test]
fn quoted_text_is_kept_inside_the_swedish_sentence() {
    let failed = Notice::RunFailed {
        playback: true,
        why: InputFailure::SessionLost(Quoted::new("org.freedesktop.portal: closed")),
    };
    assert_eq!(
        notice::swedish(&failed),
        "Uppspelningen stoppades: skrivbordet avslutade fjärrinmatningen: \
         org.freedesktop.portal: closed"
    );
    let invalid = Problem::Config(ConfigProblem::Invalid {
        file: Quoted::new("/home/me/config.toml"),
        line: Some(4),
        why: Quoted::new("expected a boolean"),
    });
    assert_eq!(
        problem::swedish(&invalid),
        "/home/me/config.toml, rad 4: expected a boolean"
    );
}

#[test]
fn recordings_are_named_as_the_swedish_menu_names_them() {
    let finished = Notice::Finished(Some(generated(Some("Recording 2026-11-09 18:04"))));
    assert_eq!(
        notice::swedish(&finished),
        "Spelade upp Inspelning 2026-11-09 18:04:05 till slutet"
    );
    // A name the user gave stays as it is, "Recording" and all, and so
    // does a saved name whose file is not known.
    let unknown = Notice::Recorded {
        stop: None,
        saving: Saving::Saved {
            name: Quoted::new("Recording 2026-11-09 18:04"),
            file: None,
        },
    };
    assert_eq!(
        notice::swedish(&unknown),
        "Sparade \u{201d}Recording 2026-11-09 18:04\u{201d}"
    );
    // A name the user gave stays as it is, "Recording" and all.
    let named = Notice::Finished(Some(generated(Some("Recording practice"))));
    assert_eq!(
        notice::swedish(&named),
        "Spelade upp Recording practice (2026-11-09 18:04:05) till slutet"
    );
    let saved = Notice::Recorded {
        stop: Some(Stop::Limit { minutes: 60 }),
        saving: Saving::Saved {
            name: Quoted::new("Recording 2026-11-09 18:04"),
            file: Some(generated(None).file),
        },
    };
    assert_eq!(
        notice::swedish(&saved),
        "Inspelningen stoppades vid sin gräns på 60 minuter. Sparade \
         \u{201d}Inspelning 2026-11-09 18:04:05\u{201d}"
    );
}

#[test]
fn the_tooltip_speaks_the_language_line_by_line() {
    let mut shown = view(Activity::Recording);
    shown.routes = Routes::default();
    shown.playing = Some(generated(None));
    shown.notice = Some(Notice::NothingToPlay);
    shown.problems = vec![Problem::Blocked(Blocked::Locked)];
    // Windows has one route of each kind, and names none.
    let routes = shown.routes.line();
    let english: Vec<String> = shown
        .details()
        .into_iter()
        .filter(|line| cfg!(target_os = "linux") || *line != routes)
        .collect();
    assert_eq!(details(&shown, Language::English), english);
    let swedish: Vec<&str> = [
        "Klickar med vänsterknappen var 100 ms",
        "Ctrl+Shift+F6 startar och stoppar klickandet",
        "Ctrl+Shift+F7 startar inspelningen, och stoppar och sparar den",
        "Meta+P spelar upp den aktuella inspelningen en gång, och stoppar den",
        "Klickar via /dev/uinput, snabbtangenter från tangentborden",
        "En inspelning stoppas av sig själv efter 60 minuter",
        "Spelar upp Inspelning 2026-11-09 18:04:05",
        "Inget att spela upp: inga inspelningar än",
        "Kan inte börja klicka: skärmen är låst",
    ]
    .into_iter()
    .filter(|line| cfg!(target_os = "linux") || !line.starts_with("Klickar via"))
    .collect();
    assert_eq!(details(&shown, Language::Swedish), swedish);
}

#[test]
fn a_missing_folder_is_named_as_each_system_names_it() {
    let (config, data) = if cfg!(windows) {
        (
            "APPDATA är inte satt till en absolut mapp",
            "LOCALAPPDATA är inte satt till en absolut mapp",
        )
    } else {
        (
            "varken XDG_CONFIG_HOME eller HOME är satt",
            "varken XDG_DATA_HOME eller HOME är satt",
        )
    };
    assert_eq!(
        problem::swedish(&Problem::Config(ConfigProblem::NoDirectory)),
        format!("ingen konfigurationsmapp: {config}")
    );
    let failed = Notice::Recorded {
        stop: None,
        saving: Saving::Failed(SaveFailure::NoDataDirectory),
    };
    assert_eq!(
        notice::swedish(&failed),
        format!("Inspelningen kunde inte sparas: ingen datamapp: {data}")
    );
}

#[test]
fn swedish_reads_as_written() {
    let modifier = Refusal::Modifier(key("leftshift"));
    let rows = [
        (
            notice::swedish(&Notice::Refused {
                start: Start::Clicking,
                why: Hindrance::OwnKey(modifier.clone()),
            }),
            "Startade inte: leftshift är en modifierare, och om programmet håller den \
             ändras vilken snabbtangent skrivbordet ser",
        ),
        (
            notice::swedish(&Notice::Refused {
                start: Start::Playback,
                why: Hindrance::ClickingOn,
            }),
            "Spelar inte upp: klickandet är på; stoppa det först",
        ),
        (
            notice::swedish(&Notice::Refused {
                start: Start::Recording,
                why: Hindrance::NoRecording(NoRecording::DesktopHotkeys),
            }),
            "Spelar inte in: inspelning går inte med skrivbordets genvägar",
        ),
        (
            notice::swedish(&Notice::Playing(PlayStart::HeldAndRelative {
                seconds: 2,
                fallback: Fallback::Unknown,
            })),
            "Spelar upp fast snabbtangenten fortfarande hölls nere efter 2 s; dess tangenter \
             blandas in i det som spelas upp. Spelar upp med relativa rörelser: \
             skärmlayouten är inte känd, så de inspelade positionerna kan inte användas",
        ),
        (
            notice::swedish(&Notice::Playing(PlayStart::Relative(Fallback::Changed))),
            "Spelar upp med relativa rörelser: en skärm som inspelningen använde har \
             flyttats, bytt storlek eller försvunnit",
        ),
        (
            notice::swedish(&Notice::Stopped(Stop::OwnKey(Refusal::HotkeyKey {
                key: key("f6"),
                trigger: "Meta+F6".to_owned().into(),
            }))),
            "Stoppat: f6 är tangenten i snabbtangenten Meta+F6, och skrivbordet kan inte \
             skilja programmets tangenttryck från dina",
        ),
        (
            notice::swedish(&Notice::Stopped(Stop::OwnKey(Refusal::Unreadable(
                "Meta+P".to_owned().into(),
            )))),
            "Stoppat: snabbtangenten \u{201d}Meta+P\u{201d} ligger inte på en \
             funktionstangent (F1 till F24), så programmet kan inte avgöra om dess egna \
             tangenttryck skulle utlösa den; ändra den i Systeminställningar",
        ),
    ];
    for (swedish, expected) in rows {
        assert_eq!(swedish, expected);
    }
}

#[test]
fn swedish_reasons_about_a_picked_point_read_as_written() {
    let rows = [
        (
            notice::swedish(&Notice::Refused {
                start: Start::Clicking,
                why: Hindrance::Screens(PointScreens::Changed),
            }),
            "Startade inte: skärmarna har ändrats sedan den fasta punkten valdes: välj den \
             igen i Inställningar",
        ),
        (
            notice::swedish(&Notice::Stopped(Stop::Screens(PointScreens::Unknown))),
            "Klickandet stoppades: skärmlayouten är inte känd, så den valda punkten kan inte \
             kontrolleras",
        ),
    ];
    for (swedish, expected) in rows {
        assert_eq!(swedish, expected);
    }
}

#[test]
fn swedish_problems_read_as_written() {
    let rows = [
        (
            problem::swedish(&Problem::Hotkeys(Unavailable::NoPermission)),
            "snabbtangenterna är inte tillgängliga: tangentborden kan inte läsas; lägg till \
             din användare i gruppen input och logga in igen, eller sätt hotkeys = \
             \"portal\" under [input] för skrivbordets genvägar",
        ),
        (
            problem::swedish(&Problem::Input(InputFailure::NotAllowed)),
            "Kan inte börja klicka: inte tillåtet i skrivbordets dialog; nästa start frågar \
             igen",
        ),
    ];
    for (swedish, expected) in rows {
        assert_eq!(swedish, expected);
    }
}

#[test]
fn every_reason_recordings_keep_movement_only_reads_as_written() {
    use auto_clicker_core::message::{NoPositions, NoScreens};

    let screens = |why| Problem::NoPositions(NoPositions::Screens(why));
    let rows = [
        (
            screens(NoScreens::NoDisplay),
            "the program started without a Wayland display (WAYLAND_DISPLAY); see the README",
            "programmet startade utan en Wayland-display (WAYLAND_DISPLAY); se README",
        ),
        (
            screens(NoScreens::CannotConnect),
            "the program could not connect to the Wayland display",
            "programmet kunde inte ansluta till Wayland-displayen",
        ),
        (
            screens(NoScreens::NoXdgOutput),
            "the desktop does not say where its screens are (no xdg-output)",
            "skrivbordet berättar inte var skärmarna är (ingen xdg-output)",
        ),
        (
            screens(NoScreens::Lost),
            "the connection to the Wayland display ended",
            "anslutningen till Wayland-displayen bröts",
        ),
        (
            screens(NoScreens::ProtocolError),
            "the Wayland display refused the program's requests",
            "Wayland-displayen avvisade programmets förfrågningar",
        ),
        (
            screens(NoScreens::NotWhole),
            "the desktop has not described every screen",
            "skrivbordet har inte beskrivit alla skärmar",
        ),
    ];
    for (problem, english, swedish) in rows {
        let english = format!("Recordings keep movement only: {english}");
        let swedish = format!("Inspelningar sparar bara rörelser: {swedish}");
        assert_eq!(
            (problem.to_string(), problem::swedish(&problem)),
            (english, swedish)
        );
    }
}

#[test]
fn every_reason_the_on_screen_display_cannot_show_reads_as_written() {
    use auto_clicker_core::message::NoOnScreen;

    let rows = [
        (
            NoOnScreen::NoDisplay,
            "the program started without a Wayland display (WAYLAND_DISPLAY); see the README",
            "programmet startade utan en Wayland-display (WAYLAND_DISPLAY); se README",
        ),
        (
            NoOnScreen::CannotConnect,
            "the program could not connect to the Wayland display",
            "programmet kunde inte ansluta till Wayland-displayen",
        ),
        (
            NoOnScreen::NoXdgOutput,
            "the desktop does not tell the program its screens' sizes (no xdg-output)",
            "skrivbordet berättar inte skärmarnas storlek för programmet (inget xdg-output)",
        ),
        (
            NoOnScreen::NoLayerShell,
            "this desktop cannot show it (no layer-shell)",
            "skrivbordet kan inte visa den (inget layer-shell)",
        ),
    ];
    for (why, english, swedish) in rows {
        let problem = Problem::NoOnScreen(why);
        let english = format!("The on-screen display cannot show: {english}");
        let swedish = format!("Skärmvisningen kan inte visas: {swedish}");
        assert_eq!(
            (problem.to_string(), problem::swedish(&problem)),
            (english, swedish)
        );
    }
}

#[test]
fn every_reason_nothing_reports_the_pointer_reads_as_written() {
    use auto_clicker_core::message::{NoPointer, NoPositions};

    let pointer = |why| Problem::NoPositions(NoPositions::Pointer(why));
    let rows = [
        (
            pointer(NoPointer::NoSource),
            "nothing on this desktop reports where the pointer is",
            "inget på det här skrivbordet rapporterar var pekaren är",
        ),
        (
            pointer(NoPointer::Unusable),
            "KWin's pointer script cannot be used; see the log",
            "KWins pekarskript kan inte användas; se loggen",
        ),
        (
            pointer(NoPointer::HyprlandNoAnswer),
            "Hyprland's socket did not answer",
            "Hyprlands socket svarade inte",
        ),
        (
            pointer(NoPointer::HyprlandUnreadable),
            "Hyprland answered in a form this program does not read",
            "Hyprland svarade i en form som programmet inte kan läsa",
        ),
        (
            pointer(NoPointer::HyprlandOtherDisplay),
            "Hyprland's socket belongs to another display",
            "Hyprlands socket hör till en annan Wayland-display",
        ),
        (
            pointer(NoPointer::DisplayNoPosition),
            "the Wayland display gave no pointer position; see the log",
            "Wayland-displayen gav ingen pekarposition; se loggen",
        ),
        (
            pointer(NoPointer::NotDpiAware),
            "the program could not be made per-monitor DPI aware; see the log",
            "programmet kunde inte göras DPI-medvetet per skärm; se loggen",
        ),
    ];
    for (problem, english, swedish) in rows {
        let english = format!("Recordings keep movement only: {english}");
        let swedish = format!("Inspelningar sparar bara rörelser: {swedish}");
        assert_eq!(
            (problem.to_string(), problem::swedish(&problem)),
            (english, swedish)
        );
    }
}

#[test]
fn swedish_tooltip_lines_read_as_written() {
    use auto_clicker_core::clicker::{Interval, Jitter, Mode, Position, Repeat};
    use auto_clicker_core::controller::Hotkey;
    use auto_clicker_core::input::{AbsolutePosition, Button};
    use auto_clicker_core::playback::Speed;
    use std::num::NonZeroU32;
    use std::time::Duration;

    let mut shown = view(Activity::Idle);
    shown.settings.interval = Interval::new(Duration::from_secs(2)).unwrap();
    shown.settings.jitter = Jitter::new(10).unwrap();
    shown.settings.button = Button::Side;
    shown.settings.repeat = Repeat::Times(NonZeroU32::new(50).unwrap());
    shown.settings.position = Position::Fixed(AbsolutePosition { x: 1, y: 2 });
    shown.play_hotkey = Hotkey::Desktop(Some(String::new()));
    shown.playback.repeat = Repeat::Times(NonZeroU32::new(3).unwrap());
    shown.playback.speed = Speed::from_ratio(1.5).unwrap();
    shown.no_recording = Some(NoRecording::DesktopHotkeys);
    let lines = details(&shown, Language::Swedish);
    assert_eq!(
        lines[..4],
        [
            "Klickar med bakåtknappen var 2 s (±10 %), 50 gånger på en fast punkt",
            "Ctrl+Shift+F6 startar och stoppar klickandet",
            "Inspelning går inte med skrivbordets genvägar: inget läser tangentborden och \
             mössen. Den kräver gruppen input, och hotkeys = \"auto\" eller \"kernel\" \
             under [input] i konfigurationen.",
            "Ingen snabbtangent spelar upp den aktuella inspelningen 3 gånger i 1,5× \
             hastighet, och stoppar den: välj en i Systeminställningar, under Genvägar",
        ]
    );
    let modes = [
        (
            Mode::DoubleClick,
            "Dubbelklickar med vänsterknappen var 100 ms",
        ),
        (Mode::HoldButton, "Håller vänsterknappen nedtryckt"),
        (Mode::KeyRepeat, "Trycker på space var 100 ms"),
        (Mode::HoldKey, "Håller space nedtryckt"),
    ];
    for (mode, line) in modes {
        let mut shown = view(Activity::Idle);
        shown.settings.mode = mode;
        shown.settings.position = Position::Fixed(AbsolutePosition { x: 1, y: 2 });
        let expected = match mode {
            Mode::DoubleClick | Mode::HoldButton => format!("{line} på en fast punkt"),
            _ => line.to_owned(),
        };
        assert_eq!(details(&shown, Language::Swedish)[0], expected, "{mode:?}");
    }
    let mut unnamed = view(Activity::Idle);
    unnamed.settings.mode = Mode::HoldKey;
    unnamed.settings.key = Key::new(248).unwrap();
    assert_eq!(
        details(&unnamed, Language::Swedish)[0],
        "Håller tangent 248 nedtryckt"
    );
    let mut forever = view(Activity::Idle);
    forever.playback.repeat = Repeat::UntilStopped;
    assert_eq!(
        details(&forever, Language::Swedish)[3],
        "Meta+P spelar upp den aktuella inspelningen tills den stoppas, och stoppar den"
    );
}

#[test]
fn windows_hotkey_refusals_name_the_hotkey_and_the_program_in_front() {
    let elevated = Notice::Refused {
        start: Start::Clicking,
        why: Hindrance::Elevated,
    };
    assert_eq!(
        elevated.to_string(),
        "Not started: Auto Clicker can't click into a program running as administrator"
    );
    assert_eq!(
        notice::swedish(&elevated),
        "Startade inte: Auto Clicker kan inte klicka i ett program som körs som administratör"
    );
    let taken = Problem::HotkeysRefused(vec![Unregistered {
        hotkey: Binding::parse("Ctrl+Shift+F7").unwrap(),
        why: NotRegistered::Taken,
    }]);
    assert_eq!(
        taken.to_string(),
        "hotkey Ctrl+Shift+F7 does not work: another program uses it"
    );
    assert_eq!(
        problem::swedish(&taken),
        "snabbtangenten Ctrl+Shift+F7 fungerar inte: ett annat program använder den"
    );
    let shared = Problem::HotkeysRefused(vec![Unregistered {
        hotkey: Binding::parse("Ctrl+Shift+Enter").unwrap(),
        why: NotRegistered::SharesKey,
    }]);
    assert_eq!(
        shared.to_string(),
        "hotkey Ctrl+Shift+Enter does not work: its key shares a virtual key with another key \
         on Windows"
    );
    assert_eq!(
        problem::swedish(&shared),
        "snabbtangenten Ctrl+Shift+Enter fungerar inte: dess tangent delar virtuell tangent med \
         en annan tangent i Windows"
    );
}
