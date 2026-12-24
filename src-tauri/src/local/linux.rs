//! Linux: what this computer needs before it can host workspaces, and adding
//! it from the start screen. Lima runs each workspace's machine with QEMU and
//! the kernel's KVM (vm-linux.yaml), which come with the computer's own system
//! rather than with the app: a processor with virtualization turned on, an
//! account that may use it (/dev/kvm), QEMU with its UEFI firmware, ssh, and
//! room for a workspace.
//!
//! The start screen's card (`SetupView`) shows while something is missing, and
//! is always drawn from what the computer says now (`Probe`), never from what
//! the app did last: QEMU added by hand, or space freed, shows by itself.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

use serde::Serialize;

use super::{machine::MIN_DISK_GIB, setup::CheckView};

const KVM: &str = "/dev/kvm";
/// Ubuntu 22.04's, the oldest Lima recommends.
const MIN_QEMU: (u32, u32) = (6, 2);
/// Where Lima looks for the UEFI firmware a machine starts with: a package of
/// its own on most systems, which QEMU's doesn't always bring.
const FIRMWARE: &[&str] = &[
    "/usr/local/share/qemu/edk2-x86_64-code.fd",
    "/usr/share/qemu/edk2-x86_64-code.fd",
    // Arch.
    "/usr/share/edk2/x64/OVMF_CODE.4m.fd",
    // Debian, Ubuntu.
    "/usr/share/OVMF/OVMF_CODE_4M.fd",
    "/usr/share/OVMF/OVMF_CODE.fd",
    // Fedora.
    "/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2",
    "/usr/share/edk2/ovmf/OVMF_CODE.fd",
    // openSUSE.
    "/usr/share/qemu/ovmf-x86_64-4m.bin",
    "/usr/share/qemu/ovmf-x86_64.bin",
];

/// Whether this account can use the kernel's virtualization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kvm {
    Ready,
    /// It's there, but not for this account.
    Denied,
    /// As Denied, and the account is already in its group: that counts from
    /// the next login.
    DeniedUntilLogin,
    Missing,
}

/// What this computer has of what hosting needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// Whether the processor offers virtualization to the system: its firmware
    /// may have it turned off, and a virtual machine may not pass it on.
    pub virtualization: bool,
    pub kvm: Kvm,
    /// QEMU's version; None when it or its disk tool isn't installed.
    pub qemu: Option<(u32, u32)>,
    pub firmware: bool,
    pub ssh: bool,
    /// Free space where workspaces go, in whole GB; None when it can't be told.
    pub free_gib: Option<u64>,
}

impl Probe {
    /// Whether every program a machine needs is installed.
    fn has_programs(&self) -> bool {
        self.qemu.is_some() && self.firmware && self.ssh
    }
}

/// What follows from a probe, in the order it's dealt with.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Finding {
    /// Something only the person can fix outside the app; what to do.
    Blocked(String),
    /// Too little space for a new workspace, in GB; those already here run on.
    NoRoom(u64),
    /// Programs or the account's access can be added from here.
    Missing,
    /// Access was given and counts from the next login.
    LogInAgain,
    Ready,
}

fn diagnose(probe: &Probe) -> Finding {
    if !probe.virtualization {
        return Finding::Blocked(
            "Its processor doesn’t offer virtualization. It’s usually turned off in the PC’s firmware (BIOS or UEFI): restart into the firmware settings and turn on Intel VT-x or AMD-V (also called SVM or Virtualization Technology). If this is itself a virtual machine, turn on nested virtualization for it.".into(),
        );
    }
    if let Some(found) = probe.qemu.filter(|found| *found < MIN_QEMU) {
        return Finding::Blocked(format!(
            "Workspaces need QEMU {} or later, and this system has {}. A newer version of your Linux system brings one.",
            version(MIN_QEMU),
            version(found)
        ));
    }
    if let Some(free) = probe.free_gib.filter(|free| *free < u64::from(MIN_DISK_GIB)) {
        return Finding::NoRoom(free);
    }
    if !probe.has_programs() || matches!(probe.kvm, Kvm::Denied | Kvm::Missing) {
        return Finding::Missing;
    }
    if probe.kvm == Kvm::DeniedUntilLogin {
        return Finding::LogInAgain;
    }
    Finding::Ready
}

fn version((major, minor): (u32, u32)) -> String {
    format!("{major}.{minor}")
}

fn no_room(free: u64) -> String {
    format!("A workspace needs {MIN_DISK_GIB} GB free in your home folder, and it has {free} GB. Free up some space.")
}

/// Asks this computer. Workspaces go in `home`. Takes a moment: run it off the
/// main thread.
pub fn probe(home: &Path) -> Probe {
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    Probe {
        virtualization: offers_virtualization(&cpuinfo) || Path::new(KVM).exists(),
        kvm: kvm(),
        qemu: said("qemu-system-x86_64", &["--version"])
            .and_then(|text| qemu_version(&text))
            .filter(|_| said("qemu-img", &["--version"]).is_some()),
        firmware: FIRMWARE.iter().any(|path| Path::new(path).is_file()),
        ssh: on_path("ssh") && on_path("ssh-keygen"),
        free_gib: free_gib(home),
    }
}

/// Whether /proc/cpuinfo lists Intel's or AMD's virtualization.
fn offers_virtualization(cpuinfo: &str) -> bool {
    let flags = cpuinfo.lines().find(|line| line.starts_with("flags"));
    flags.is_some_and(|line| line.split_whitespace().any(|flag| flag == "vmx" || flag == "svm"))
}

fn kvm() -> Kvm {
    if !Path::new(KVM).exists() {
        return Kvm::Missing;
    }
    if std::fs::OpenOptions::new().read(true).write(true).open(KVM).is_ok() {
        return Kvm::Ready;
    }
    // By name `id` reads the account's groups as they are now; this process
    // keeps the ones it got at login.
    let groups = account().and_then(|account| said("id", &["-nG", &account]));
    let given = groups.is_some_and(|groups| groups.split_whitespace().any(|group| group == "kvm"));
    if given {
        Kvm::DeniedUntilLogin
    } else {
        Kvm::Denied
    }
}

fn account() -> Option<String> {
    said("id", &["-un"]).map(|name| name.trim().to_string()).filter(|name| !name.is_empty())
}

/// "QEMU emulator version 8.2.2 (Debian …)" → (8, 2).
fn qemu_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split("version ").nth(1)?.split(|ch: char| !ch.is_ascii_digit());
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// Free space where `path` is or will be, in whole GB.
fn free_gib(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|path| path.is_dir())?;
    let output = command("df").args(["-Pk", "--"]).arg(existing).output().ok()?;
    free_kib(&String::from_utf8_lossy(&output.stdout)).map(|kib| kib >> 20)
}

/// The Available column of `df -Pk`, whose second line is the one filesystem.
/// Read from the right end's "NN%": a device's name may have spaces.
fn free_kib(text: &str) -> Option<u64> {
    let fields: Vec<&str> = text.lines().nth(1)?.split_whitespace().collect();
    let used = fields.iter().position(|field| field.ends_with('%'))?;
    fields.get(used.checked_sub(1)?)?.parse().ok()
}

/// A program of the computer's own, in its own language-neutral words.
fn command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("LC_ALL", "C").stdin(Stdio::null());
    leave_appimage(&mut command);
    command
}

/// What a program printed, when it's there and ended well.
fn said(program: &str, args: &[&str]) -> Option<String> {
    let output = command(program).args(args).stderr(Stdio::null()).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// An AppImage points its own programs at the libraries inside it through the
/// environment. The computer's (QEMU, ssh) must not load those: `command` gets
/// the environment without them.
pub fn leave_appimage(command: &mut Command) {
    let Some(inside) = std::env::var_os("APPDIR").filter(|dir| !dir.is_empty()) else { return };
    for (name, value) in std::env::vars_os() {
        match outside(&value, Path::new(&inside)) {
            Outside::Unchanged => {}
            Outside::Rest(rest) => {
                command.env(name, rest);
            }
            Outside::Nothing => {
                command.env_remove(name);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Outside {
    /// It names nothing inside.
    Unchanged,
    Rest(OsString),
    Nothing,
}

/// What is left of a variable (one path, or several with colons) without the
/// paths inside `inside`.
fn outside(value: &OsStr, inside: &Path) -> Outside {
    let all: Vec<PathBuf> = std::env::split_paths(value).collect();
    let kept: Vec<&PathBuf> = all.iter().filter(|path| !path.starts_with(inside)).collect();
    if kept.len() == all.len() {
        return Outside::Unchanged;
    }
    if kept.iter().all(|path| path.as_os_str().is_empty()) {
        return Outside::Nothing;
    }
    std::env::join_paths(kept).map_or(Outside::Nothing, Outside::Rest)
}

/// Lima, somewhere that stays while its machines run. An AppImage is only
/// there while the app is open, and the machines keep running after it quits:
/// from one, its Lima (`bundled`) is copied to `kept` first, once per version
/// of the app. Installed packages stay where they are.
pub fn lasting_lima(bundled: PathBuf, kept: &Path) -> std::io::Result<PathBuf> {
    match std::env::var_os("APPDIR") {
        Some(inside) if bundled.starts_with(&inside) => copied_lima(&bundled, kept, env!("CARGO_PKG_VERSION")),
        _ => Ok(bundled),
    }
}

fn copied_lima(bundled: &Path, kept: &Path, version: &str) -> std::io::Result<PathBuf> {
    let copy = kept.join(version);
    if copy.is_dir() {
        return Ok(copy);
    }
    std::fs::create_dir_all(kept)?;
    // Under another name until it's whole, so one cut short is never used.
    let partial = kept.join(format!("{version}.partial"));
    if partial.exists() {
        std::fs::remove_dir_all(&partial)?;
    }
    copy_folder(bundled, &partial)?;
    std::fs::rename(&partial, &copy)?;
    // Other versions' copies. A machine started from one keeps running: Linux
    // keeps a program's file while it runs.
    for old in std::fs::read_dir(kept)?.flatten().filter(|entry| entry.path() != copy) {
        let _ = std::fs::remove_dir_all(old.path());
    }
    Ok(copy)
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Whether a machine may be started: Lima runs one without KVM in software,
/// too slow for Möbius. Development builds can allow that to try the rest
/// (MOBIUS_ALLOW_EMULATION).
pub fn check_kvm() -> Result<(), String> {
    if emulation_allowed() {
        return Ok(());
    }
    match kvm() {
        Kvm::Ready => Ok(()),
        Kvm::DeniedUntilLogin => {
            Err("Log out of this computer and back in first: your account may use its virtualization from then on.".into())
        }
        Kvm::Denied => Err("Your account isn’t allowed to use this computer’s virtualization (/dev/kvm).".into()),
        Kvm::Missing => Err(
            "This computer’s virtualization isn’t available (/dev/kvm is missing). Check that it’s turned on in the PC’s firmware (BIOS or UEFI).".into(),
        ),
    }
}

fn emulation_allowed() -> bool {
    cfg!(debug_assertions) && std::env::var_os("MOBIUS_ALLOW_EMULATION").is_some()
}

/// Why no workspace can be made in `home` now: asked as one is, since space
/// and access may have changed since the card last looked.
pub fn check_new(home: &Path) -> Result<(), String> {
    check_kvm()?;
    match free_gib(home) {
        Some(free) if free < u64::from(MIN_DISK_GIB) => Err(no_room(free)),
        _ => Ok(()),
    }
}

/// How this computer's system installs its own packages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Packages {
    program: &'static str,
    /// Run as root, after the program's name.
    install: &'static str,
}

const PACKAGES: &[Packages] = &[
    // Debian, Ubuntu, Mint. One broken source, often another program's, fails
    // the whole update: the install goes on, and fails itself if it can't.
    Packages {
        program: "apt-get",
        install: "update || true; DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends qemu-system-x86 qemu-utils ovmf openssh-client",
    },
    // Fedora.
    Packages { program: "dnf", install: "install -y qemu-system-x86 qemu-img edk2-ovmf openssh-clients" },
    // Arch, Manjaro.
    Packages { program: "pacman", install: "-S --needed --noconfirm qemu-base edk2-ovmf openssh" },
    // openSUSE.
    Packages { program: "zypper", install: "--non-interactive install qemu-x86 qemu-img qemu-ovmf-x86_64 openssh-clients" },
];

impl Packages {
    fn of_this_computer() -> Option<Self> {
        PACKAGES.iter().copied().find(|packages| on_path(packages.program))
    }

    fn command(&self) -> String {
        format!("{} {}", self.program, self.install)
    }
}

/// What Set up runs as root, for account "$1": the packages when they're
/// missing (`packages`), the kernel's virtualization if it isn't loaded, and
/// the account's access to it. Only ever through the group made for that
/// ("kvm"), which counts from the next login; setfacl, where it's installed,
/// gives the access until then too.
fn setup_script(packages: Option<&str>) -> String {
    format!(
        r#"set -e
{}
[ -e /dev/kvm ] || modprobe kvm_intel 2>/dev/null || modprobe kvm_amd 2>/dev/null || true
if [ -e /dev/kvm ] && [ "$(stat -c %G /dev/kvm)" = kvm ]; then
  usermod -aG kvm "$1"
  setfacl -m "u:$1:rw" /dev/kvm 2>/dev/null || true
fi"#,
        packages.unwrap_or(":")
    )
}

/// How setting up ended, when not well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetUpError {
    /// The person closed the password prompt.
    Declined,
    Failed(String),
}

/// Adds what `probe` lacks, as root once the person allows it in their
/// system's own prompt (pkexec). Blocks for the minutes it takes.
pub fn set_up(probe: &Probe) -> Result<(), SetUpError> {
    let failed = |reason: &str| Err(SetUpError::Failed(reason.into()));
    let packages = if probe.has_programs() {
        None
    } else {
        match Packages::of_this_computer() {
            Some(packages) => Some(packages.command()),
            None => return failed("The app doesn’t know how this system installs programs."),
        }
    };
    if !on_path("pkexec") {
        return failed("This system has no password prompt the app can use (pkexec).");
    }
    let Some(account) = account() else { return failed("Couldn’t tell which account this is.") };
    let output = command("pkexec")
        .args(["/bin/sh", "-c", &setup_script(packages.as_deref()), "mobius-setup", &account])
        .output()
        .map_err(|error| SetUpError::Failed(format!("Couldn’t ask for permission: {error}")))?;
    ended(output.status.code(), &String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr))
}

/// pkexec gives back the script's own code, 126 when the person closed the
/// prompt, or 127 when they weren't allowed (a wrong password too). 127 has
/// other causes, so what pkexec says then decides.
fn ended(code: Option<i32>, stdout: &str, stderr: &str) -> Result<(), SetUpError> {
    match code {
        Some(0) => Ok(()),
        Some(126) => Err(SetUpError::Declined),
        Some(127) if stderr.contains("Error executing command as another user: Not authorized") => {
            Err(SetUpError::Failed(
                "The password wasn’t accepted, or your account isn’t allowed to install software on this computer."
                    .into(),
            ))
        }
        _ => {
            let last = |text: &str| {
                text.lines().rev().find(|line| !line.trim().is_empty()).map(|line| line.trim().to_string())
            };
            Err(SetUpError::Failed(
                last(stderr).or_else(|| last(stdout)).unwrap_or_else(|| "It stopped without saying why.".into()),
            ))
        }
    }
}

/// How to do by hand what Set up does, for a terminal.
fn by_hand(packages: Option<Packages>) -> String {
    match packages {
        Some(packages) => format!(
            "You can also do it in a terminal, then log out and back in: sudo sh -c '{}' && sudo usermod -aG kvm $USER",
            packages.command()
        ),
        None => "You can also do it yourself: install QEMU (qemu-system-x86_64 and qemu-img), its UEFI firmware (OVMF) and the OpenSSH client with your system’s software manager, add your account to the “kvm” group, then log out and back in.".into(),
    }
}

/// What the start screen shows of setting this computer up (ui/launcher.js
/// renderLinuxSetup). Every word is the app's; the page only lays it out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupView {
    /// "checking" | "blocked" | "setup" | "installing" | "log-in-again"
    pub step: &'static str,
    pub headline: &'static str,
    pub detail: Option<String>,
    /// Whether `detail` is something wrong rather than a note.
    pub failure: bool,
    pub checks: Vec<CheckView>,
    pub hint: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    probe: Option<Probe>,
    checking: bool,
    installing: bool,
    problem: Option<SetUpError>,
}

/// The card's state. `home` is where workspaces go.
pub struct Setup {
    home: PathBuf,
    state: Mutex<State>,
}

impl Setup {
    pub fn new(home: PathBuf) -> Self {
        Self { home, state: Mutex::default() }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Begins a look at the computer; false while one or an install is under way.
    pub fn begin_check(&self) -> bool {
        let mut state = self.state();
        let free = !state.checking && !state.installing;
        state.checking |= free;
        free
    }

    pub fn checked(&self, probe: Probe) {
        let mut state = self.state();
        // Ready now: what once went wrong no longer matters.
        if diagnose(&probe) == Finding::Ready {
            state.problem = None;
        }
        state.probe = Some(probe);
        state.checking = false;
    }

    /// Begins setting up, giving what the last look found; None unless that's
    /// what the card offers, or while one is under way.
    pub fn begin_install(&self) -> Option<Probe> {
        let mut state = self.state();
        let probe = state.probe.clone().filter(|probe| diagnose(probe) == Finding::Missing)?;
        if state.installing {
            return None;
        }
        state.installing = true;
        state.problem = None;
        Some(probe)
    }

    /// Setting up ended, and `probe` is what the computer has since. Without
    /// an error but still not there, the card says so rather than ask again
    /// as if nothing had happened.
    pub fn installed(&self, result: Result<(), SetUpError>, probe: Probe) {
        let mut state = self.state();
        state.problem = match result {
            Ok(()) if probe.kvm == Kvm::Missing => Some(SetUpError::Failed(
                "The system still doesn’t offer virtualization (/dev/kvm is missing). Check that it’s turned on in the PC’s firmware (BIOS or UEFI).".into(),
            )),
            Ok(()) if diagnose(&probe) == Finding::Missing => {
                Some(SetUpError::Failed("Something is still missing, as the list shows.".into()))
            }
            Ok(()) => None,
            Err(error) => Some(error),
        };
        state.probe = Some(probe);
        state.installing = false;
    }

    /// The card, or None when there's nothing to set up.
    pub fn view(&self) -> Option<SetupView> {
        if emulation_allowed() {
            return None;
        }
        self.view_with(Packages::of_this_computer())
    }

    fn view_with(&self, packages: Option<Packages>) -> Option<SetupView> {
        const NOT_YET: &str = "This computer can’t host a workspace yet.";
        let state = self.state();
        let view =
            |step, headline| SetupView { step, headline, detail: None, failure: false, checks: Vec::new(), hint: None };
        let Some(probe) = &state.probe else {
            return Some(view("checking", "Checking this computer…"));
        };
        if state.installing {
            return Some(SetupView {
                hint: Some("If your system asks for your password, enter it to go on.".into()),
                ..view("installing", "Setting up this computer… This takes a few minutes. Keep Möbius open.")
            });
        }
        let checks = checklist(probe);
        Some(match diagnose(probe) {
            Finding::Ready => return None,
            Finding::Blocked(reason) => {
                SetupView { detail: Some(reason), failure: true, checks, ..view("blocked", NOT_YET) }
            }
            Finding::NoRoom(free) => SetupView {
                detail: Some(no_room(free)),
                failure: true,
                checks,
                ..view("blocked", "This computer doesn’t have room for a new workspace.")
            },
            Finding::LogInAgain => SetupView {
                checks,
                ..view("log-in-again", "Almost ready: log out of this computer and back in, then open Möbius again.")
            },
            Finding::Missing => {
                let (detail, failure) = match &state.problem {
                    None => (None, false),
                    Some(SetUpError::Declined) => (Some("Permission wasn’t given, so nothing changed.".into()), false),
                    Some(SetUpError::Failed(reason)) => (Some(format!("Setting up didn’t work: {reason}")), true),
                };
                let hint = if failure {
                    by_hand(packages)
                } else {
                    "Your system asks for your password first. Then what’s missing is installed from your system’s own software, and your account is allowed to use virtualization.".into()
                };
                SetupView {
                    detail,
                    failure,
                    checks,
                    hint: Some(hint),
                    ..view("setup", "This computer can host a workspace once it has what’s missing below.")
                }
            }
        })
    }
}

fn checklist(probe: &Probe) -> Vec<CheckView> {
    let check = |label, state, value: String| CheckView { label, state, value };
    let installed = |label, there| {
        if there {
            check(label, "ok", "Installed".into())
        } else {
            check(label, "bad", "Not installed".into())
        }
    };
    vec![
        if probe.virtualization {
            check("Virtualization", "ok", "On".into())
        } else {
            check("Virtualization", "bad", "Not offered by the processor".into())
        },
        match probe.kvm {
            Kvm::Ready => check("Access to virtualization", "ok", "Allowed".into()),
            Kvm::Denied => check("Access to virtualization", "bad", "Not allowed for your account".into()),
            Kvm::DeniedUntilLogin => check("Access to virtualization", "wait", "From your next login".into()),
            Kvm::Missing => check("Access to virtualization", "bad", "Not available".into()),
        },
        match probe.qemu {
            Some(found) if found >= MIN_QEMU => check("QEMU", "ok", format!("Version {}", version(found))),
            Some(found) => {
                check("QEMU", "bad", format!("Version {}, needs {} or later", version(found), version(MIN_QEMU)))
            }
            None => check("QEMU", "bad", "Not installed".into()),
        },
        installed("UEFI firmware for QEMU", probe.firmware),
        installed("SSH", probe.ssh),
        match probe.free_gib {
            Some(free) if free >= u64::from(MIN_DISK_GIB) => {
                check("Space for a workspace", "ok", format!("{free} GB free"))
            }
            Some(free) => check("Space for a workspace", "bad", format!("{free} GB free, needs {MIN_DISK_GIB} GB")),
            None => check("Space for a workspace", "unknown", "Couldn’t tell".into()),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Probe {
        Probe {
            virtualization: true,
            kvm: Kvm::Ready,
            qemu: Some((8, 2)),
            firmware: true,
            ssh: true,
            free_gib: Some(200),
        }
    }

    fn after(probe: Probe) -> Setup {
        let setup = Setup::new("/home/sam/.mobius-desktop/lima".into());
        assert!(setup.begin_check());
        setup.checked(probe);
        setup
    }

    fn step(probe: Probe) -> Option<&'static str> {
        after(probe).view_with(Some(PACKAGES[0])).map(|view| view.step)
    }

    #[test]
    fn the_card_shows_only_while_something_is_missing() {
        assert_eq!(step(ready()), None);
        // Space that can't be told isn't taken for none.
        assert_eq!(step(Probe { free_gib: None, ..ready() }), None);
        assert_eq!(step(Probe { qemu: None, ..ready() }), Some("setup"));
        assert_eq!(step(Probe { firmware: false, ..ready() }), Some("setup"));
        assert_eq!(step(Probe { ssh: false, ..ready() }), Some("setup"));
        assert_eq!(step(Probe { kvm: Kvm::Denied, ..ready() }), Some("setup"));
        assert_eq!(step(Probe { kvm: Kvm::Missing, ..ready() }), Some("setup"));
        assert_eq!(step(Probe { kvm: Kvm::DeniedUntilLogin, ..ready() }), Some("log-in-again"));
        // Before the first look nothing is said to be missing.
        assert_eq!(Setup::new("/x".into()).view_with(None).unwrap().step, "checking");
    }

    #[test]
    fn what_only_the_person_can_fix_comes_before_installing_anything() {
        let nothing = Probe {
            virtualization: false,
            kvm: Kvm::Missing,
            qemu: None,
            firmware: false,
            ssh: false,
            free_gib: Some(3),
        };
        let card = after(nothing);
        let view = card.view_with(None).unwrap();
        assert_eq!((view.step, view.failure), ("blocked", true));
        assert!(view.detail.unwrap().contains("firmware"));
        assert_eq!(card.begin_install(), None);
        for (probe, said) in
            [(Probe { free_gib: Some(15), ..ready() }, "15 GB"), (Probe { qemu: Some((5, 2)), ..ready() }, "5.2")]
        {
            let view = after(probe).view_with(None).unwrap();
            assert_eq!(view.step, "blocked");
            assert!(view.detail.unwrap().contains(said));
        }
    }

    #[test]
    fn a_no_in_the_password_prompt_is_a_note_and_a_failure_says_the_way_by_hand() {
        let missing = Probe { qemu: None, ..ready() };
        let card = after(missing.clone());
        assert_eq!(card.begin_install(), Some(missing.clone()));
        // One prompt per press, and no look ends the install.
        assert_eq!(card.begin_install(), None);
        assert!(!card.begin_check());
        assert_eq!(card.view_with(None).unwrap().step, "installing");
        card.installed(ended(Some(126), "", "Error executing command"), missing.clone());
        let view = card.view_with(Some(PACKAGES[0])).unwrap();
        assert_eq!((view.step, view.failure), ("setup", false));
        assert!(!view.hint.unwrap().contains("terminal"));

        card.begin_install().unwrap();
        card.installed(ended(Some(100), "Reading lists\n", "E: Unable to locate package qemu\n"), missing);
        let view = card.view_with(Some(PACKAGES[0])).unwrap();
        assert!(view.failure && view.detail.unwrap().ends_with("E: Unable to locate package qemu"));
        assert!(view.hint.unwrap().contains("sudo sh -c 'apt-get update"));
        // Added by hand meanwhile: the next look settles it.
        assert!(card.begin_check());
        card.checked(ready());
        assert_eq!(card.view_with(None), None);
    }

    #[test]
    fn a_refused_password_is_said_in_the_apps_words() {
        let said = |stderr: &str| match ended(Some(127), "", stderr) {
            Err(SetUpError::Failed(reason)) => reason,
            other => panic!("not a failure: {other:?}"),
        };
        let refused = "Error executing command as another user: Not authorized\n\nThis incident has been reported.\n";
        assert!(said(refused).starts_with("The password wasn’t accepted"));
        // The same code for something else keeps its own reason.
        let no_prompt = "Error executing command as another user: No authentication agent found.";
        assert_eq!(said(no_prompt), no_prompt);
        assert_eq!(said("mobius-setup: 2: apt-get: not found\n"), "mobius-setup: 2: apt-get: not found");
    }

    #[test]
    fn a_setup_that_ended_well_but_left_something_missing_says_so() {
        let missing = Probe { kvm: Kvm::Missing, ..ready() };
        let card = after(missing.clone());
        card.begin_install().unwrap();
        card.installed(Ok(()), missing);
        let view = card.view_with(None).unwrap();
        assert!(view.failure && view.detail.unwrap().contains("firmware"));
        card.begin_install().unwrap();
        card.installed(Ok(()), Probe { kvm: Kvm::DeniedUntilLogin, ..ready() });
        assert_eq!(card.view_with(None).unwrap().step, "log-in-again");
    }

    #[test]
    fn the_account_only_ever_joins_the_group_made_for_virtualization() {
        let script = setup_script(None);
        assert!(script.contains(r#"[ "$(stat -c %G /dev/kvm)" = kvm ]"#));
        assert_eq!(script.matches("usermod").count(), 1);
        assert!(script.contains(r#"usermod -aG kvm "$1""#));
        // Nothing is installed when only the access is missing.
        assert!(!PACKAGES.iter().any(|packages| script.contains(packages.program)));
        for packages in PACKAGES {
            assert!(setup_script(Some(&packages.command())).contains(&packages.command()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_broken_package_source_doesnt_stop_the_install_and_a_failed_install_says_why() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mobius-setup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The only program Set up finds here, so nothing of this computer changes.
        let set_up = |install: &str| {
            let apt = dir.join("apt-get");
            let update = "echo 'E: The repository is not signed.' >&2; exit 100";
            std::fs::write(&apt, format!("#!/bin/sh\nif [ \"$1\" = update ]; then {update}; fi\n{install}\n")).unwrap();
            std::fs::set_permissions(&apt, std::fs::Permissions::from_mode(0o755)).unwrap();
            let output = Command::new("/bin/sh")
                .args(["-c", &setup_script(Some(&PACKAGES[0].command())), "mobius-setup", "sam"])
                .env("PATH", &dir)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout).into_owned();
            (ended(output.status.code(), &said, &String::from_utf8_lossy(&output.stderr)), said)
        };
        let (result, said) = set_up("echo \"$@\"");
        assert_eq!(result, Ok(()));
        assert!(said.starts_with("install -y ") && said.contains("qemu-system-x86"));
        let (result, _) = set_up("echo 'E: Unable to locate package ovmf' >&2; exit 100");
        assert_eq!(result, Err(SetUpError::Failed("E: Unable to locate package ovmf".into())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_the_computer_says_is_read() {
        assert!(offers_virtualization("processor : 0\nflags\t\t: fpu vme svm sse\n"));
        assert!(offers_virtualization("flags : fpu vmx\n"));
        assert!(!offers_virtualization("flags : fpu vme\nvmx flags : vnmi\n"));
        assert_eq!(qemu_version("QEMU emulator version 6.2.0 (Debian 1:6.2+dfsg-2ubuntu6.32)\n"), Some((6, 2)));
        assert_eq!(qemu_version("QEMU emulator version 11.2.0\n"), Some((11, 2)));
        assert_eq!(qemu_version("something else"), None);
        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/my disk 100 40 52428800 45% /home\n";
        assert_eq!(free_kib(df), Some(52_428_800));
        assert_eq!(free_kib("Filesystem\n"), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_computers_programs_dont_see_inside_the_appimage() {
        let inside = Path::new("/tmp/.mount_mobius");
        let left = |value: &str| outside(OsStr::new(value), inside);
        assert_eq!(left("/usr/bin:/bin"), Outside::Unchanged);
        assert_eq!(left("/tmp/.mount_mobius/usr/bin:/usr/bin"), Outside::Rest("/usr/bin".into()));
        assert_eq!(left("/tmp/.mount_mobius/usr/lib"), Outside::Nothing);
        assert_eq!(left("/tmp/.mount_mobius/usr/lib:"), Outside::Nothing);
        // Only what is inside it, not what merely begins the same.
        assert_eq!(left("/tmp/.mount_mobius2/lib"), Outside::Unchanged);
    }

    #[cfg(unix)]
    #[test]
    fn an_appimages_lima_is_copied_whole_once_per_version() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mobius-linux-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (bundled, kept) = (dir.join("bundled"), dir.join("kept"));
        std::fs::create_dir_all(bundled.join("bin")).unwrap();
        std::fs::write(bundled.join("bin/limactl"), "one").unwrap();
        std::fs::set_permissions(bundled.join("bin/limactl"), std::fs::Permissions::from_mode(0o755)).unwrap();
        // A copy cut short, and an older version's.
        std::fs::create_dir_all(kept.join("2.partial/bin")).unwrap();
        std::fs::create_dir_all(kept.join("1/bin")).unwrap();

        let copy = copied_lima(&bundled, &kept, "2").unwrap();
        assert_eq!(copy, kept.join("2"));
        let limactl = copy.join("bin/limactl");
        assert_eq!(std::fs::metadata(&limactl).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::read_dir(&kept).unwrap().count(), 1);
        // Never written again under a machine that runs from it.
        std::fs::write(bundled.join("bin/limactl"), "two").unwrap();
        copied_lima(&bundled, &kept, "2").unwrap();
        assert_eq!(std::fs::read_to_string(&limactl).unwrap(), "one");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
