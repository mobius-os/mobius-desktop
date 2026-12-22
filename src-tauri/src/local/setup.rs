//! Setting up WSL from the start screen (Windows), step by step: check this
//! PC, choose the drive workspaces go on, install (or finish a partial
//! install), restart, and reopen. Something broken or half-installed can be
//! removed to start over. What the PC has is always asked of Windows
//! (`wsl::Probe`), never assumed from what the app did last.

use std::sync::Mutex;

use serde::Serialize;

use super::{wsl, DriveChoice};

/// Windows 10 version 2004: the first that runs WSL 2 with the WSL program.
const MIN_BUILD: u32 = 19041;

/// What the probe says of WSL on this PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// Something only the person can fix outside the app; what to do.
    Blocked(String),
    /// Windows waits for a restart to finish turning WSL's parts on or off.
    RestartPending,
    Ready,
    /// What's missing: the WSL program, Virtual Machine Platform, or both
    /// (not installed). One of them is a partial install.
    Missing {
        program: bool,
        platform: bool,
    },
}

pub fn diagnose(probe: &wsl::Probe) -> Finding {
    if let Some(build) = probe.build.filter(|build| *build < MIN_BUILD) {
        return Finding::Blocked(format!(
            "WSL needs Windows 10 version 2004 (build {MIN_BUILD}) or later, and this PC has build {build}. Update Windows (Settings › Windows Update), then open Möbius again."
        ));
    }
    if probe.restart == Some(true) {
        return Finding::RestartPending;
    }
    if virtualization(probe) == Some(false) {
        return Finding::Blocked(
            "Virtualization is turned off in this PC's firmware (BIOS or UEFI). Restart into the firmware settings, turn on Intel VT-x or AMD-V (also called SVM or Virtualization Technology), then open Möbius again.".into(),
        );
    }
    // An unknown platform state isn't taken for missing: WSL itself says
    // when it can't start.
    let platform_missing = probe.vmp.is_some_and(|state| state != 1);
    match (probe.program, platform_missing) {
        (true, false) => Finding::Ready,
        (program, platform) => {
            Finding::Missing { program: !program, platform: platform || !program && probe.vmp.is_none() }
        }
    }
}

/// Whether the PC can run virtual machines: a hypervisor already runs, or
/// the firmware has virtualization on. None when Windows didn't say.
fn virtualization(probe: &wsl::Probe) -> Option<bool> {
    if probe.hypervisor == Some(true) {
        return Some(true);
    }
    probe.firmware
}

/// What the app is doing about WSL, besides waiting for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Activity {
    Idle,
    Checking,
    Installing,
    Removing,
}

/// Which way the last finished install or removal went, for what follows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Last {
    Nothing,
    Installed,
    Removed,
}

#[derive(Debug)]
struct State {
    probe: Option<wsl::Probe>,
    activity: Activity,
    last: Last,
    /// Why the last action didn't go as asked (the person's No in Windows'
    /// prompt, the installer's words, a restart that didn't happen).
    problem: Option<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Problem {
    text: String,
    /// A failure (shown in red) rather than a note.
    failure: bool,
}

pub struct Setup {
    wsl: wsl::Wsl,
    state: Mutex<State>,
}

/// One line of the PC's checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckView {
    pub label: &'static str,
    /// "ok" | "bad" | "unknown" | "wait"
    pub state: &'static str,
    pub value: String,
}

/// What the start screen shows of setting up WSL (ui/launcher.js renderWslSetup).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupView {
    /// "checking" | "blocked" | "setup" | "installing" | "removing" | "restart" | "ready"
    pub step: &'static str,
    pub headline: String,
    pub detail: Option<String>,
    /// Whether `detail` is a failure rather than a note.
    pub failure: bool,
    pub checks: Vec<CheckView>,
    /// The setup step's button: "Install WSL" or "Finish installing WSL".
    pub install_label: Option<&'static str>,
    /// Whether Install can be pressed once a drive with room is chosen:
    /// Windows' own drive has the space WSL needs, as measured now.
    pub system_roomy: bool,
    /// Whether that space couldn't be measured: Install waits for it, and the
    /// card also says how to add WSL by hand.
    pub space_unknown: bool,
    /// Remove WSL and start over: offered while something of WSL is there
    /// and it isn't working.
    pub can_remove: bool,
    /// The drives workspaces may go on, at the setup step.
    pub drives: Option<DriveChoice>,
}

impl Setup {
    pub fn new(wsl: wsl::Wsl) -> Self {
        let state = State { probe: None, activity: Activity::Idle, last: Last::Nothing, problem: None };
        Self { wsl, state: Mutex::new(state) }
    }

    pub fn wsl(&self) -> &wsl::Wsl {
        &self.wsl
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Begins a check unless something is under way, another check included:
    /// each one ends (`checked`) before the next begins, so none can end an
    /// install or removal that followed it. False when it can't.
    pub fn begin_check(&self) -> bool {
        let mut state = self.state();
        if state.activity != Activity::Idle {
            return false;
        }
        state.activity = Activity::Checking;
        true
    }

    /// The check's answer. The installer's words from before a restart are
    /// kept with a partial install, as what's known of why.
    pub fn checked(&self, probe: wsl::Probe) {
        let mut state = self.state();
        match diagnose(&probe) {
            Finding::Missing { .. } if state.problem.is_none() => {
                state.problem = self
                    .wsl
                    .last_install()
                    .map(|said| Problem { text: format!("WSL’s installer last said: {said}"), failure: true });
            }
            // Working now: what the installer once said no longer applies.
            Finding::Ready => self.wsl.forget_install(),
            _ => {}
        }
        state.probe = Some(probe);
        state.activity = Activity::Idle;
    }

    /// Begins installing (or finishing) WSL; false unless the setup step
    /// shows and Windows' drive has room, as measured now (`free_gib`; None
    /// when it couldn't be, which is never taken for room, nor for what was
    /// measured before). The chosen drive was checked by the caller.
    pub fn begin_install(&self, free_gib: Option<u64>) -> bool {
        let mut state = self.state();
        if let Some(probe) = state.probe.as_mut() {
            probe.system_free_gib = free_gib;
        }
        let ready = state.activity == Activity::Idle
            && state.probe.as_ref().is_some_and(|probe| {
                matches!(diagnose(probe), Finding::Missing { .. }) && roomy(probe.system_free_gib)
            });
        if ready {
            state.activity = Activity::Installing;
            state.problem = None;
        }
        ready
    }

    /// Begins removing WSL; false unless removing is offered.
    pub fn begin_remove(&self) -> bool {
        let mut state = self.state();
        let offered = state.activity == Activity::Idle && state.probe.as_ref().is_some_and(removable);
        if offered {
            state.activity = Activity::Removing;
            state.problem = None;
        }
        offered
    }

    /// How an install or removal ended; a check follows it.
    pub fn ended(&self, result: Result<(), wsl::InstallError>) {
        let mut state = self.state();
        let removing = state.activity == Activity::Removing;
        state.problem = match result {
            Ok(()) => {
                state.last = if removing { Last::Removed } else { Last::Installed };
                None
            }
            Err(wsl::InstallError::Declined) => {
                Some(Problem { text: "Windows didn’t get permission, so nothing changed.".into(), failure: false })
            }
            Err(wsl::InstallError::Failed(reason)) => Some(Problem { text: reason, failure: true }),
        };
        state.activity = Activity::Checking;
    }

    /// Whether the restart step shows (Restart now may be pressed).
    pub fn awaits_restart(&self) -> bool {
        let state = self.state();
        state.activity == Activity::Idle
            && state.probe.as_ref().is_some_and(|probe| diagnose(probe) == Finding::RestartPending)
    }

    /// Something the person asked for didn't happen: Restart now didn't
    /// restart, or the chosen drive had no room.
    pub fn failed(&self, reason: String) {
        self.state().problem = Some(Problem { text: reason, failure: true });
    }

    /// What the card shows. None when there's nothing to set up: WSL is
    /// ready and this run of the app already uses it (`hosting`).
    /// `space` is Windows' drive's free space measured now, None when it
    /// couldn't be; `drives` the drive list for the setup step.
    pub fn view(&self, hosting: bool, space: Option<u64>, drives: Option<DriveChoice>) -> Option<SetupView> {
        let state = self.state();
        let mut probe = state.probe.clone();
        if let Some(probe) = probe.as_mut() {
            probe.system_free_gib = space;
        }
        let finding = probe.as_ref().map(diagnose);
        if hosting && finding == Some(Finding::Ready) && state.activity == Activity::Idle {
            return None;
        }
        let checks = probe.as_ref().map(checklist).unwrap_or_default();
        let problem = state.problem.clone();
        let mut view = SetupView {
            step: "checking",
            headline: "Checking this PC for WSL…".into(),
            detail: None,
            failure: false,
            checks,
            install_label: None,
            system_roomy: false,
            space_unknown: false,
            can_remove: false,
            drives: None,
        };
        match (&state.activity, finding) {
            (Activity::Installing, _) => {
                view.step = "installing";
                view.headline = "Installing WSL… This takes a few minutes. Keep Möbius open.".into();
            }
            (Activity::Removing, _) => {
                view.step = "removing";
                view.headline = "Removing WSL…".into();
            }
            (Activity::Checking, _) | (_, None) => {}
            (Activity::Idle, Some(Finding::Blocked(reason))) => {
                view.step = "blocked";
                view.headline = "This PC can’t run WSL yet.".into();
                view.detail = Some(reason);
                view.failure = true;
            }
            (Activity::Idle, Some(Finding::RestartPending)) => {
                view.step = "restart";
                view.headline = match state.last {
                    Last::Removed => "WSL is removed. Restart Windows to finish, then open Möbius to install it again.",
                    _ => "Restart Windows to finish setting up WSL, then open Möbius again.",
                }
                .into();
            }
            (Activity::Idle, Some(Finding::Ready)) => {
                view.step = "ready";
                view.headline = "WSL is ready. Reopen Möbius to start using it.".into();
            }
            (Activity::Idle, Some(Finding::Missing { program, platform })) => {
                let probe = probe.as_ref().expect("a finding comes from a probe");
                view.step = "setup";
                view.system_roomy = roomy(probe.system_free_gib);
                view.space_unknown = probe.system_free_gib.is_none();
                view.can_remove = removable(probe);
                view.drives = drives;
                let partial = program != platform;
                view.headline = if partial {
                    let missing = if program { "the WSL program" } else { "Virtual Machine Platform" };
                    format!("WSL is partly installed: {missing} is missing.")
                } else {
                    "This computer can host a workspace once it has the Windows Subsystem for Linux (WSL).".into()
                };
                view.install_label =
                    Some(if partial || view.can_remove { "Finish installing WSL" } else { "Install WSL" });
                if !view.system_roomy {
                    let needs = format!(
                        "WSL installs on {}, Windows’ own drive, and needs about {} GB free there.",
                        self.wsl.drive(),
                        wsl::NEEDS_FREE_GIB
                    );
                    view.detail = Some(match probe.system_free_gib {
                        Some(free) => format!(
                            "{needs} It has {free} GB. Free up space (Settings › System › Storage): this updates by itself."
                        ),
                        None => format!(
                            "{needs} The app couldn’t measure how much it has, so it can’t install WSL yet. It keeps trying; Check again tries now."
                        ),
                    });
                    view.failure = true;
                }
            }
        }
        if view.detail.is_none() && state.activity == Activity::Idle {
            if let Some(problem) = problem {
                view.detail = Some(problem.text);
                view.failure = problem.failure;
            }
        }
        Some(view)
    }
}

/// Whether Windows' drive has the room WSL needs. Unknown isn't room: WSL's
/// installer can say it succeeded on a full disk (`Wsl::last_install`).
fn roomy(free_gib: Option<u64>) -> bool {
    free_gib.is_some_and(|free| free >= wsl::NEEDS_FREE_GIB)
}

/// Remove WSL and start over is offered when something of it is there and
/// it isn't working: the program, or either of its Windows features on.
fn removable(probe: &wsl::Probe) -> bool {
    let something = probe.program || probe.vmp == Some(1) || probe.wsl_feature == Some(1);
    something && matches!(diagnose(probe), Finding::Missing { .. })
}

/// The PC's checklist, from what Windows said.
fn checklist(probe: &wsl::Probe) -> Vec<CheckView> {
    let check = |label, state, value: String| CheckView { label, state, value };
    let mut checks = vec![
        match probe.build {
            Some(build) if build >= MIN_BUILD => check("Windows version", "ok", format!("Build {build}")),
            Some(build) => check("Windows version", "bad", format!("Build {build}, needs {MIN_BUILD} or later")),
            None => check("Windows version", "unknown", "Couldn’t tell".into()),
        },
        match virtualization(probe) {
            Some(true) => check("Virtualization", "ok", "On".into()),
            Some(false) => check("Virtualization", "bad", "Off in the PC’s firmware".into()),
            None => check("Virtualization", "unknown", "Couldn’t tell".into()),
        },
        match probe.system_free_gib {
            Some(free) if free >= wsl::NEEDS_FREE_GIB => {
                check("Space for WSL on Windows’ drive", "ok", format!("{free} GB free"))
            }
            Some(free) => check(
                "Space for WSL on Windows’ drive",
                "bad",
                format!("{free} GB free, needs {} GB", wsl::NEEDS_FREE_GIB),
            ),
            None => check("Space for WSL on Windows’ drive", "unknown", "Couldn’t tell".into()),
        },
        if probe.program {
            check("WSL program", "ok", "Installed".into())
        } else {
            check("WSL program", "bad", "Not installed".into())
        },
        match probe.vmp {
            Some(1) => check("Virtual Machine Platform", "ok", "On".into()),
            Some(_) => check("Virtual Machine Platform", "bad", "Off".into()),
            None => check("Virtual Machine Platform", "unknown", "Couldn’t tell".into()),
        },
    ];
    if probe.restart == Some(true) {
        checks.push(check("Restart", "wait", "Windows is waiting for one".into()));
    }
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PC that has everything WSL needs.
    fn ready() -> wsl::Probe {
        wsl::Probe {
            build: Some(22631),
            vmp: Some(1),
            wsl_feature: Some(2),
            hypervisor: Some(true),
            firmware: Some(false),
            restart: Some(false),
            program: true,
            system_free_gib: Some(37),
        }
    }

    fn setup_with(probe: wsl::Probe) -> Setup {
        let dir = std::env::temp_dir().join(format!("mobius-setup-test-{}", std::process::id()));
        let setup = Setup::new(wsl::Wsl::new("wsl.exe".into(), dir.join("machines"), dir.join("cache")));
        setup.checked(probe);
        setup
    }

    #[test]
    fn what_this_pc_has_says_whether_wsl_is_ready_missing_partial_or_blocked() {
        assert_eq!(diagnose(&ready()), Finding::Ready);
        let none = wsl::Probe { program: false, vmp: Some(2), ..ready() };
        assert_eq!(diagnose(&none), Finding::Missing { program: true, platform: true });
        let no_program = wsl::Probe { program: false, ..ready() };
        assert_eq!(diagnose(&no_program), Finding::Missing { program: true, platform: false });
        let no_platform = wsl::Probe { vmp: Some(2), ..ready() };
        assert_eq!(diagnose(&no_platform), Finding::Missing { program: false, platform: true });
        let pending = wsl::Probe { restart: Some(true), program: false, ..ready() };
        assert_eq!(diagnose(&pending), Finding::RestartPending);
        let old = wsl::Probe { build: Some(18363), ..ready() };
        assert!(matches!(diagnose(&old), Finding::Blocked(reason) if reason.contains("build 18363")));
        let off = wsl::Probe { hypervisor: Some(false), firmware: Some(false), ..ready() };
        assert!(matches!(diagnose(&off), Finding::Blocked(reason) if reason.contains("firmware")));
        // A running hypervisor makes the firmware answer false: not blocked.
        assert_eq!(diagnose(&wsl::Probe { hypervisor: Some(true), firmware: Some(false), ..ready() }), Finding::Ready);
        // What Windows couldn't tell isn't taken for missing.
        assert_eq!(diagnose(&wsl::Probe { vmp: None, hypervisor: None, firmware: None, ..ready() }), Finding::Ready);
    }

    #[test]
    fn a_partial_install_says_what_is_missing_and_offers_to_finish_or_start_over() {
        let setup = setup_with(wsl::Probe { program: false, ..ready() });
        let view = setup.view(false, Some(37), None).unwrap();
        assert_eq!(view.step, "setup");
        assert_eq!(view.headline, "WSL is partly installed: the WSL program is missing.");
        assert_eq!(view.install_label, Some("Finish installing WSL"));
        assert!(view.can_remove && view.system_roomy);
        let checks: Vec<(&str, &str)> = view.checks.iter().map(|check| (check.label, check.state)).collect();
        assert_eq!(
            checks,
            [
                ("Windows version", "ok"),
                ("Virtualization", "ok"),
                ("Space for WSL on Windows’ drive", "ok"),
                ("WSL program", "bad"),
                ("Virtual Machine Platform", "ok"),
            ]
        );
    }

    #[test]
    fn nothing_installed_offers_install_and_no_removal() {
        let setup = setup_with(wsl::Probe { program: false, vmp: Some(2), wsl_feature: Some(2), ..ready() });
        let view = setup.view(false, Some(37), None).unwrap();
        assert_eq!((view.step, view.install_label, view.can_remove), ("setup", Some("Install WSL"), false));
        assert!(setup.begin_install(Some(37)));
        assert_eq!(setup.view(false, Some(37), None).unwrap().step, "installing");
        // Not twice.
        assert!(!setup.begin_install(Some(37)));
    }

    #[test]
    fn one_check_at_a_time_so_none_ends_an_install_that_followed_another() {
        let missing = wsl::Probe { program: false, vmp: Some(2), ..ready() };
        // The first check, as the app opens.
        let setup = Setup::new(wsl::Wsl::new("wsl.exe".into(), "machines".into(), "cache".into()));
        assert_eq!(setup.view(false, Some(37), None).unwrap().step, "checking");
        assert!(setup.begin_check());
        // Check again, pressed meanwhile: it's the same check.
        assert!(!setup.begin_check());
        setup.checked(missing.clone());
        // Check again, pressed twice before the start screen heard back.
        assert!(setup.begin_check());
        assert!(!setup.begin_check());
        setup.checked(missing.clone());
        assert!(setup.begin_install(Some(37)));
        assert!(!setup.begin_check());
        // The check that follows an install is the only one too.
        setup.ended(Ok(()));
        assert!(!setup.begin_check());
        setup.checked(missing);
        assert!(setup.begin_check());
    }

    #[test]
    fn short_of_space_on_windows_drive_install_waits_and_says_why_as_measured() {
        let setup = setup_with(wsl::Probe { program: false, vmp: Some(2), ..ready() });
        let short = setup.view(false, Some(1), None).unwrap();
        assert!(!short.system_roomy);
        assert!(short.detail.unwrap().contains("needs about 3 GB free there. It has 1 GB."));
        // Freed space shows at the next measure.
        assert!(setup.view(false, Some(3), None).unwrap().system_roomy);
    }

    #[test]
    fn install_asks_for_the_space_as_it_is_when_pressed() {
        // Roomy when checked, then filled up before Install was pressed.
        let setup = setup_with(wsl::Probe { program: false, vmp: Some(2), ..ready() });
        assert!(!setup.begin_install(Some(1)));
        let short = setup.view(false, Some(1), None).unwrap();
        assert_eq!((short.step, short.system_roomy, short.space_unknown), ("setup", false, false));
        // Space freed: it goes ahead.
        assert!(setup.begin_install(Some(3)));
    }

    #[test]
    fn space_that_cant_be_measured_holds_install_back_whatever_was_measured_before() {
        let missing = wsl::Probe { program: false, vmp: Some(2), ..ready() };
        // Roomy when checked, then not measured; and never measured at all.
        let measured_before = setup_with(missing.clone());
        let never_measured = setup_with(wsl::Probe { system_free_gib: None, ..missing });
        assert!(measured_before.view(false, Some(37), None).unwrap().system_roomy);
        for setup in [measured_before, never_measured] {
            assert!(!setup.begin_install(None));
            let view = setup.view(false, None, None).unwrap();
            assert_eq!((view.step, view.system_roomy, view.space_unknown), ("setup", false, true));
            assert!(view.failure && view.detail.unwrap().contains("couldn’t measure"));
            let space = view.checks.iter().find(|check| check.label.starts_with("Space")).unwrap();
            assert_eq!(space.state, "unknown");
            // Measured again, it goes ahead.
            assert!(setup.begin_install(Some(3)));
        }
    }

    #[test]
    fn after_installing_a_pending_restart_is_the_next_step_and_after_removing_it_says_so() {
        let setup = setup_with(wsl::Probe { program: false, vmp: Some(2), ..ready() });
        assert!(setup.begin_install(Some(37)));
        setup.ended(Ok(()));
        setup.checked(wsl::Probe { restart: Some(true), ..ready() });
        let view = setup.view(false, Some(37), None).unwrap();
        assert_eq!(view.step, "restart");
        assert!(setup.awaits_restart());
        assert_eq!(view.checks.last().map(|check| check.state), Some("wait"));

        let broken = setup_with(wsl::Probe { program: false, ..ready() });
        assert!(broken.begin_remove());
        assert_eq!(broken.view(false, None, None).unwrap().step, "removing");
        broken.ended(Ok(()));
        broken.checked(wsl::Probe { restart: Some(true), program: false, ..ready() });
        assert!(broken.view(false, None, None).unwrap().headline.starts_with("WSL is removed."));
    }

    #[test]
    fn a_no_in_windows_prompt_or_a_failure_is_said_on_the_setup_step() {
        let setup = setup_with(wsl::Probe { program: false, vmp: Some(2), ..ready() });
        assert!(setup.begin_install(Some(37)));
        setup.ended(Err(wsl::InstallError::Declined));
        setup.checked(wsl::Probe { program: false, vmp: Some(2), ..ready() });
        let view = setup.view(false, Some(37), None).unwrap();
        assert_eq!(
            (view.detail.as_deref(), view.failure),
            (Some("Windows didn’t get permission, so nothing changed."), false)
        );
        assert!(setup.begin_install(Some(37)));
        setup.ended(Err(wsl::InstallError::Failed("There is not enough space on the disk.".into())));
        setup.checked(wsl::Probe { program: false, vmp: Some(2), ..ready() });
        let view = setup.view(false, Some(37), None).unwrap();
        assert_eq!((view.detail.as_deref(), view.failure), (Some("There is not enough space on the disk."), true));
    }

    #[test]
    fn ready_without_a_restart_offers_to_reopen_and_once_in_use_there_is_nothing_to_show() {
        let setup = setup_with(ready());
        assert_eq!(setup.view(false, Some(37), None).unwrap().step, "ready");
        assert_eq!(setup.view(true, Some(37), None), None);
        // In use, but missing a part: the wizard shows.
        let setup = setup_with(wsl::Probe { vmp: Some(2), ..ready() });
        assert_eq!(setup.view(true, Some(37), None).unwrap().step, "setup");
    }
}
