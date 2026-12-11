//! The daemon's messages in the window's language, through the window's
//! catalogue: one function per family of messages. Text from another
//! program, quoted in a message, is shown as it is.

use auto_clicker_core::config::Reason;
use auto_clicker_core::controller::{Blocked, NoRecording};
use auto_clicker_core::hotkeys::{NotRegistered, Unavailable, Unregistered};
use auto_clicker_core::message::{
    ConfigProblem, Failure, InputFailure, NoOnScreen, NoPointer, NoPositions, NoScreens, Problem,
    Unavailability,
};
use auto_clicker_core::playback::Speed;
use slint::SharedString;

use crate::ui::Texts;

mod notice;

/// Shows numbers with the decimal separator of the window's language, and
/// names folders and refusals as the window's system does.
pub struct Said<'a> {
    pub texts: &'a Texts<'a>,
    pub decimal: char,
    /// The window runs on Windows.
    pub windows: bool,
}

/// `text` as Slint takes it.
fn s(text: impl ToString) -> SharedString {
    text.to_string().into()
}

impl Said<'_> {
    pub fn problem(&self, problem: &Problem) -> SharedString {
        let t = self.texts;
        match problem {
            Problem::Config(problem) => self.config(problem),
            Problem::Hotkeys(why) => self.unavailable(why),
            // Windows' alone: this window never sees it on Linux.
            Problem::HotkeysRefused(refused) => {
                let said: Vec<SharedString> =
                    refused.iter().map(|r| self.unregistered(r)).collect();
                s(said.join("; "))
            }
            Problem::Blocked(why) => t.invoke_problem_clicking(self.blocked(why)),
            Problem::Input(why) => t.invoke_problem_clicking(self.input(why)),
            Problem::Unlisted(why) => t.invoke_problem_unlisted(s(why)),
            Problem::CurrentUnread(why) => t.invoke_problem_current_unread(s(why)),
            Problem::CurrentUnkept(why) => t.invoke_problem_current_unkept(s(why)),
            Problem::NoPositions(why) => t.invoke_problem_no_positions(self.no_positions(*why)),
            Problem::NoOnScreen(why) => t.invoke_problem_no_on_screen(self.no_on_screen(*why)),
        }
    }

    /// Why the on-screen display cannot show.
    pub fn no_on_screen(&self, why: NoOnScreen) -> SharedString {
        let t = self.texts;
        match why {
            NoOnScreen::NoDisplay => t.invoke_no_screens_no_display(),
            NoOnScreen::CannotConnect => t.invoke_no_screens_cannot_connect(),
            NoOnScreen::NoXdgOutput => t.invoke_no_on_screen_no_xdg_output(),
            NoOnScreen::NoLayerShell => t.invoke_no_on_screen_no_layer_shell(),
        }
    }

    fn no_positions(&self, why: NoPositions) -> SharedString {
        match why {
            NoPositions::Screens(why) => self.no_screens(why),
            NoPositions::Pointer(why) => self.no_pointer(why),
        }
    }

    /// Why the screen layout is not known.
    pub fn no_screens(&self, why: NoScreens) -> SharedString {
        let t = self.texts;
        match why {
            NoScreens::NoDisplay => t.invoke_no_screens_no_display(),
            NoScreens::CannotConnect => t.invoke_no_screens_cannot_connect(),
            NoScreens::NoXdgOutput => t.invoke_no_screens_no_xdg_output(),
            NoScreens::Lost => t.invoke_no_screens_lost(),
            NoScreens::ProtocolError => t.invoke_no_screens_protocol_error(),
            NoScreens::NotWhole => t.invoke_no_screens_not_whole(),
        }
    }

    fn no_pointer(&self, why: NoPointer) -> SharedString {
        let t = self.texts;
        match why {
            NoPointer::NoSource => t.invoke_no_pointer_no_source(),
            NoPointer::Unusable => t.invoke_no_pointer_unusable(),
            NoPointer::HyprlandNoAnswer => t.invoke_no_pointer_hyprland_no_answer(),
            NoPointer::HyprlandUnreadable => t.invoke_no_pointer_hyprland_unreadable(),
            NoPointer::HyprlandOtherDisplay => t.invoke_no_pointer_hyprland_other_display(),
            NoPointer::DisplayNoPosition => t.invoke_no_pointer_display_no_position(),
            NoPointer::NotDpiAware => t.invoke_no_pointer_not_dpi_aware(),
        }
    }

    fn config(&self, problem: &ConfigProblem) -> SharedString {
        let t = self.texts;
        match problem {
            ConfigProblem::NoDirectory if self.windows => t.invoke_config_no_directory_windows(),
            ConfigProblem::NoDirectory => t.invoke_config_no_directory(),
            ConfigProblem::Unreadable { file, why } => t.invoke_config_unreadable(s(file), s(why)),
            ConfigProblem::Invalid {
                file,
                line: Some(line),
                why,
            } => t.invoke_config_invalid_at(s(file), s(line), s(why)),
            ConfigProblem::Invalid {
                file,
                line: None,
                why,
            } => t.invoke_config_invalid(s(file), s(why)),
        }
    }

    pub(super) fn blocked(&self, why: &Blocked) -> SharedString {
        let t = self.texts;
        match why {
            Blocked::Locked => t.invoke_blocked_locked(),
            Blocked::Inactive => t.invoke_blocked_inactive(),
            Blocked::Sleeping => t.invoke_blocked_sleeping(),
            Blocked::EarlierReleasing => t.invoke_blocked_earlier_releasing(),
            Blocked::Unknown(why) => t.invoke_blocked_unknown(s(why)),
        }
    }

    pub(super) fn input(&self, why: &InputFailure) -> SharedString {
        let t = self.texts;
        match why {
            InputFailure::NoPermission(e) => t.invoke_input_no_permission(s(e)),
            InputFailure::UinputMissing(e) => t.invoke_input_uinput_missing(s(e)),
            InputFailure::CreateDevice(e) => t.invoke_input_create_device(s(e)),
            InputFailure::Write(e) => t.invoke_input_write(s(e)),
            InputFailure::PortalUnavailable(why) => t.invoke_input_portal_unavailable(s(why)),
            InputFailure::NotAllowed => t.invoke_input_not_allowed(),
            InputFailure::AllowedNow => t.invoke_input_allowed_now(),
            InputFailure::Portal(why) => t.invoke_input_portal(s(why)),
            InputFailure::SessionLost(why) => t.invoke_input_session_lost(s(why)),
            InputFailure::Timer(e) => t.invoke_input_timer(s(e)),
        }
    }

    pub(super) fn unavailable(&self, why: &Unavailable) -> SharedString {
        let t = self.texts;
        match why {
            Unavailable::NoKeyboard => t.invoke_hotkeys_no_keyboard(),
            Unavailable::NoPermission => t.invoke_hotkeys_no_permission(),
            Unavailable::ReadFailed(e) => t.invoke_hotkeys_read_failed(s(e)),
            Unavailable::WatchFailed(e) => t.invoke_hotkeys_watch_failed(s(e)),
            Unavailable::Desktop(why) => t.invoke_hotkeys_desktop(s(why)),
        }
    }

    pub fn no_recording(&self, why: &NoRecording) -> SharedString {
        match why {
            NoRecording::DesktopHotkeys => self.texts.invoke_no_recording_desktop(),
            NoRecording::Keyboards(why) => self.unavailable(why),
        }
    }

    /// A hotkey Windows did not take.
    fn unregistered(&self, refused: &Unregistered) -> SharedString {
        let hotkey = s(refused.hotkey);
        match &refused.why {
            NotRegistered::Taken => self.texts.invoke_hotkey_taken(hotkey),
            NotRegistered::Failed(why) => self.texts.invoke_hotkey_refused(hotkey, s(why)),
            NotRegistered::SharesKey => self.texts.invoke_hotkey_shares_key(hotkey),
        }
    }

    pub fn failure(&self, why: &Failure) -> SharedString {
        let t = self.texts;
        match why {
            Failure::NoConfigDirectory if self.windows => {
                t.invoke_failure_no_config_directory_windows()
            }
            Failure::NoConfigDirectory => t.invoke_failure_no_config_directory(),
            Failure::Write(why) => t.invoke_failure_write(s(why)),
            Failure::BadToken => t.invoke_failure_bad_token(),
            Failure::Desktop(why) => s(why),
            Failure::NotOpened => t.invoke_failure_not_opened(),
            Failure::Hotkeys(why) => self.unavailable(why),
            Failure::NotRegisteredInTime => t.invoke_failure_not_registered_in_time(),
        }
    }

    pub fn unavailability(&self, why: &Unavailability) -> SharedString {
        let t = self.texts;
        match why {
            Unavailability::DesktopDelivers => t.invoke_desktop_delivers(),
            Unavailability::Blocked(why) => self.blocked(why),
            Unavailability::ReadsKeyboards => t.invoke_reads_keyboards(),
            Unavailability::NoShortcuts => t.invoke_no_shortcuts(),
            Unavailability::Hotkeys(why) => self.unavailable(why),
            Unavailability::ScreensUnknown(why) => t.invoke_screens_unknown(self.no_screens(*why)),
            Unavailability::ScreensChanged => t.invoke_screens_changed(),
        }
    }

    pub fn reason(&self, why: &Reason) -> SharedString {
        let t = self.texts;
        match why {
            Reason::TrayStartDelay { max } => t.invoke_reason_tray_start_delay(s(max)),
            Reason::Interval { floor, max, double } => {
                let ask = if *double {
                    Texts::invoke_reason_interval_double
                } else {
                    Texts::invoke_reason_interval
                };
                ask(t, s(floor), s(max))
            }
            Reason::Rate { floor, max, double } => self.rate(*floor, *max, *double),
            Reason::Jitter { max } => t.invoke_reason_jitter(s(max)),
            Reason::Speed => {
                t.invoke_reason_speed(self.number(Speed::SLOWEST), self.number(Speed::FASTEST))
            }
            Reason::KeyCode { code } => t.invoke_reason_key_code(s(code)),
            Reason::Count { count } => t.invoke_reason_count(s(count), s(u32::MAX)),
            Reason::BoundTwice(hotkey) => t.invoke_reason_bound_twice(s(hotkey)),
            Reason::OnClickerKey(hotkey) => t.invoke_reason_on_clicker_key(s(hotkey)),
            Reason::Binding(why) => s(why),
            Reason::DesktopChooses => t.invoke_desktop_delivers(),
            Reason::NotRegistered(refused) => self.unregistered(refused),
        }
    }

    fn rate(&self, floor: u64, max: u64, double: bool) -> SharedString {
        let (least, most) = Reason::rates(floor, max);
        let ask = if double {
            Texts::invoke_reason_rate_double
        } else {
            Texts::invoke_reason_rate
        };
        ask(
            self.texts,
            self.number(format!("{least:.6}")),
            self.number(most),
        )
    }

    /// `number` with the window's decimal separator.
    fn number(&self, number: impl ToString) -> SharedString {
        s(number.to_string().replace('.', &self.decimal.to_string()))
    }
}
