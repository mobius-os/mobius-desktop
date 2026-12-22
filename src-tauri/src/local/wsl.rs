//! Windows: each workspace's machine is a WSL 2 distribution of its own,
//! imported from Debian 13 and named `Mobius-<machine>`, so the app's machines
//! stay apart from any distribution the person uses themselves.
//!
//! What differs from a Mac (lima.rs):
//! - Processors and memory are WSL's, shared by every distribution on the
//!   computer (`.wslconfig`), so the app doesn't size them; the disk grows as
//!   it fills, up to WSL's own limit.
//! - Every distribution runs in one Linux VM with one network, so two
//!   workspaces running Docker at once would fight over its network rules:
//!   only one runs at a time (local::start says which to stop).
//! - A distribution isn't a virtual machine of its own: WSL runs them all in
//!   one. Its settings (/etc/wsl.conf) don't mount Windows' drives and don't
//!   let Windows programs be run from inside, but its root can undo both, or
//!   mount a drive by hand, with the person's own rights to their files. The
//!   start screen and README say so.
//! - The workspace's port reaches Windows through WSL's localhost forwarding,
//!   on loopback only.
//! - The setup script (provision.sh) is kept in the machine and run by a
//!   systemd unit at every Start, as Lima runs it at every boot.
//!
//! Every call blocks until wsl.exe finishes: run them off the main thread.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use base64::Engine as _;
use sha2::{Digest, Sha256};

use super::lima::{Listing, Machine};

/// Names of the app's distributions start with this.
const PREFIX: &str = "Mobius-";

/// Debian 13 (trixie), amd64: the root filesystem of the official Docker
/// image, as one layer (debuerreotype/docker-debian-artifacts@487d983,
/// trixie/oci). `wsl --import` takes it as it is; it's checked against its
/// digest before it's used.
const DEBIAN_REPOSITORY: &str = "library/debian";
const DEBIAN_LAYER: &str = "b0a8c25fcc4a1bd6fb20746ceefa341604da76e8a8044eb166aa1ed4933a72c4";
const DEBIAN_LAYER_SIZE: u64 = 49_503_992;

/// How long a Start may take to run the setup script (the first one installs
/// Docker); Lima's own limit is ten minutes.
const SETUP_WITHIN: Duration = Duration::from_secs(20 * 60);

/// Free space, in GB, Install WSL needs on Windows' own drive, where WSL
/// always goes: WSL 3.0.5 is about 1.2 GB installed, its installer about
/// 0.4 GB downloaded to Windows' Temp, and Windows Installer keeps a copy
/// while it works; the rest is margin. A workspace's own space is asked of
/// the drive it goes on, when it's made.
pub const NEEDS_FREE_GIB: u64 = 3;

/// The folder a workspace's machine goes in, on a drive other than the one
/// the app keeps its data on: `D:\Mobius workspaces\m-<id>`.
const WORKSPACES_FOLDER: &str = "Mobius workspaces";

/// Never a console window for wsl.exe (CREATE_NO_WINDOW).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Settings of every machine: systemd runs it, as on a server; Windows drives
/// aren't mounted and Windows programs can't be started from inside. That
/// keeps things from reaching Windows by accident; it isn't a boundary for the
/// machine's root, who can change these settings or mount a drive by hand.
const WSL_CONF: &str = "[boot]
systemd=true

[automount]
enabled=false
mountFsTab=false

[interop]
enabled=false
appendWindowsPath=false

[user]
default=root
";

/// Runs the setup script at every Start (`Wsl::start`).
const PROVISION_UNIT: &str = "[Unit]
Description=Set up the Möbius workspace
After=network-online.target
Wants=network-online.target

[Service]
Type=oneshot
ExecStart=/usr/local/sbin/mobius-provision
TimeoutStartSec=infinity
";

/// The first boot of a new machine, before systemd runs it: what Debian's
/// Docker image leaves out and a machine needs. The image's tweaks for
/// building containers go (services that never start on install, and writes
/// that don't survive a power cut). Docker uses the legacy iptables, which
/// every WSL kernel has. Safe to repeat: a first boot that was interrupted, even
/// while installing, is run again whole (`Wsl::finish`).
const FIRST_BOOT: &str = "set -eux
export DEBIAN_FRONTEND=noninteractive
rm -f /usr/sbin/policy-rc.d /etc/dpkg/dpkg.cfg.d/docker-apt-speedup
dpkg --configure -a
apt-get update
apt-get install -y --no-install-recommends systemd systemd-sysv dbus iptables ca-certificates
update-alternatives --set iptables /usr/sbin/iptables-legacy
update-alternatives --set ip6tables /usr/sbin/ip6tables-legacy
";

/// Starts the machine's setup and waits for it; on failure says why from its log.
const START: &str = "set -u
systemctl is-system-running --wait >/dev/null 2>&1 || true
if ! systemctl start mobius-provision.service; then
  journalctl -u mobius-provision.service -n 15 --no-pager -o cat >&2 || true
  exit 1
fi
";

#[derive(Debug, Clone)]
pub struct Wsl {
    wsl: PathBuf,
    /// Where each machine's disk lives, a folder per machine.
    home: PathBuf,
    /// Where Debian's root filesystem is kept once downloaded.
    cache: PathBuf,
    /// A file for each wsl.exe sent into a machine, which that wsl.exe holds
    /// open until it ends (`held`): Windows keeps count, so it's known after
    /// the app was closed and opened again too (`still_entering`).
    entering: PathBuf,
}

impl Wsl {
    pub fn new(wsl: PathBuf, home: PathBuf, cache: PathBuf) -> Self {
        let entering = cache.with_file_name("entering");
        Self { wsl, home, cache, entering }
    }

    /// Whether this computer has WSL the app can use: the one from the
    /// Microsoft Store (`wsl --version` only exists there), which runs systemd.
    pub fn installed(&self) -> bool {
        self.wsl.is_file() && self.command(&["--version"]).output().is_ok_and(|output| output.status.success())
    }

    /// Adds WSL to this computer with wsl.exe's own installer (`wsl --install
    /// --no-distribution`: the Store WSL and Windows' Virtual Machine
    /// Platform), run as administrator once the person allows it in Windows'
    /// own prompt, with no window. Its words go to a file in the app's cache
    /// (an elevated program can't hand back its output). Blocks for the
    /// minutes it takes; Windows must restart afterwards.
    pub fn install(&self) -> Result<(), InstallError> {
        std::fs::create_dir_all(&self.cache).map_err(|error| InstallError::Failed(error.to_string()))?;
        let log = self.install_log();
        let _ = std::fs::remove_file(&log);
        let code = elevated::run_hidden(&install_command_line(&self.wsl, &log));
        let said = std::fs::read(&log).map(|bytes| decode(&bytes)).unwrap_or_default();
        match code {
            // Its words are kept: when WSL still isn't ready after the restart,
            // they are what's known of why (`last_install`). 3010 is Windows'
            // "done, restart to finish".
            Ok(0 | 3010) => Ok(()),
            result => {
                let _ = std::fs::remove_file(&log);
                Err(match result {
                    Ok(code) => InstallError::Failed(install_failure(&said, code)),
                    Err(error) => error,
                })
            }
        }
    }

    fn install_log(&self) -> PathBuf {
        self.cache.join("wsl-install.log")
    }

    /// Removes WSL to start over, as administrator once the person allows it:
    /// stops it, uninstalls the WSL program and turns off Virtual Machine
    /// Platform and the Windows Subsystem for Linux feature. Distributions'
    /// files stay on disk. Windows must restart afterwards; what's left is
    /// told by the next `probe`, so its exit code isn't relied on.
    pub fn remove(&self) -> Result<(), InstallError> {
        std::fs::create_dir_all(&self.cache).map_err(|error| InstallError::Failed(error.to_string()))?;
        let log = self.cache.join("wsl-remove.log");
        let _ = std::fs::remove_file(&log);
        let dism = self.wsl.with_file_name("dism.exe");
        let result = elevated::run_hidden(&remove_command_line(&self.wsl, &dism, &log)).map(|_| ());
        let _ = std::fs::remove_file(self.install_log());
        result
    }

    /// What this PC has of what WSL needs, asked without administrator rights:
    /// Windows' build, Virtual Machine Platform and the Windows Subsystem for
    /// Linux feature, virtualization, a pending restart (PowerShell, no
    /// window), and whether the WSL program answers. Takes a second or two.
    pub fn probe(&self) -> Probe {
        let mut probe = self.ask_windows().unwrap_or_default();
        probe.program = self.installed();
        probe.system_free_gib = self.free_gib();
        probe
    }

    fn ask_windows(&self) -> Option<Probe> {
        let powershell = self.wsl.with_file_name("WindowsPowerShell").join("v1.0").join("powershell.exe");
        let script: Vec<u8> = PROBE.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(script);
        let mut command = Command::new(powershell);
        command
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        let mut child = command.spawn().ok()?;
        let stdout = drain(child.stdout.take());
        if wait_within(&mut child, Duration::from_secs(60)).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        parse_probe(&decode(&stdout.join().ok()?))
    }

    /// Puts WSL's swap file on the drive the person chose (`base`, a
    /// `Drive`'s) in their WSL settings (`config`, %USERPROFILE%\.wslconfig),
    /// unless they already chose one: by default it sits in Temp on Windows'
    /// own drive, where it can take a quarter of the computer's memory.
    pub fn put_swap_file(config: &Path, base: &Path) -> Result<(), String> {
        let text = match std::fs::read_to_string(config) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("Couldn't read WSL's settings: {error}")),
        };
        let Some(changed) = with_swap_file(&text, &base.join("wsl-swap.vhdx")) else { return Ok(()) };
        std::fs::create_dir_all(base).map_err(|error| format!("Couldn't make a folder for WSL's swap file: {error}"))?;
        std::fs::write(config, changed).map_err(|error| format!("Couldn't save WSL's settings: {error}"))
    }

    /// What the last Install WSL that ended well said, while WSL still isn't
    /// ready (its installer can say it succeeded when it didn't, as on a full
    /// disk). None when there was none.
    pub fn last_install(&self) -> Option<String> {
        let said = decode(&std::fs::read(self.install_log()).ok()?);
        Some(last_line(&said).unwrap_or_else(|| "Its installer left no message.".into()))
    }

    /// WSL is ready: the last install's words are no longer needed.
    pub fn forget_install(&self) {
        let _ = std::fs::remove_file(self.install_log());
    }

    /// Free space on Windows' own drive, where WSL installs, in whole GB;
    /// None where it can't be told. Asked of the nearest folder: Windows
    /// can't measure through a file, and wsl.exe is one once WSL is there.
    pub fn free_gib(&self) -> Option<u64> {
        let existing = self.wsl.ancestors().find(|path| path.is_dir())?;
        disk::free_bytes(existing).map(|bytes| bytes >> 30)
    }

    /// Windows' own drive, as Windows names it ("C:").
    pub fn drive(&self) -> String {
        drive_name(&self.wsl).unwrap_or_else(|| "Windows' drive".into())
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.wsl);
        command
            .args(args)
            // wsl.exe's own messages in UTF-8 rather than UTF-16.
            .env("WSL_UTF8", "1")
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        command
    }

    /// Runs wsl.exe itself (not a command in a machine).
    fn run(&self, args: &[&str]) -> Result<String, String> {
        let output = self.command(args).output().map_err(|error| format!("Couldn't run WSL: {error}"))?;
        let (stdout, stderr) = (decode(&output.stdout), decode(&output.stderr));
        if output.status.success() {
            Ok(stdout)
        } else {
            Err(failure_message(&stdout, &stderr))
        }
    }

    /// Runs `script` with sh as root in machine `name`, given on its input so
    /// nothing in it passes through Windows' command line. Gives up after
    /// `within`, without ending it: that wouldn't stop WSL from starting the
    /// machine for it, and only its own end tells that WSL is done
    /// (`still_entering`). A stopped machine is started by this.
    fn script(&self, name: &str, script: &str, within: Duration) -> Result<String, String> {
        let distro = distro(name);
        let mut command = self.command(&["--distribution", &distro, "--user", "root", "--exec", "/bin/sh", "-s"]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let (mut child, errors) = self.enter(name, command)?;
        let stdout = drain(child.stdout.take());
        if let Some(mut stdin) = child.stdin.take() {
            // A machine that can't start closes its input early: its reason is on stderr.
            let _ = stdin.write_all(script.as_bytes());
        }
        let status = wait_within(&mut child, within)?;
        let stdout = decode(&stdout.join().unwrap_or_default());
        let stderr = decode(&std::fs::read(&errors).unwrap_or_default());
        held::released(&errors);
        if status.success() {
            Ok(stdout)
        } else {
            Err(failure_message(&stdout, &stderr))
        }
    }

    /// Runs `command`, a wsl.exe sent into machine `name`, with its errors in
    /// the file it's known by, also given back. Without that file it isn't run:
    /// nothing would tell that WSL may still start the machine.
    fn enter(&self, name: &str, mut command: Command) -> Result<(Child, PathBuf), String> {
        let untold = |error| format!("Couldn't keep track of WSL: {error}");
        std::fs::create_dir_all(&self.entering).map_err(untold)?;
        let mut number = 0;
        let (file, errors) = loop {
            let errors = self.entering.join(format!("{name}.{number}"));
            match held::create(&errors) {
                Ok(file) => break (file, errors),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(untold(error)),
            }
        };
        let child = command.stderr(file).spawn();
        // The app's own hold on the file ends here.
        drop(command);
        match child {
            Ok(child) => Ok((child, errors)),
            Err(error) => {
                held::released(&errors);
                Err(format!("Couldn't run WSL: {error}"))
            }
        }
    }

    /// A machine other than `but` that one of the app's own wsl.exe is still
    /// in, or on its way into, whichever run of the app sent it: while it
    /// doesn't show as running, WSL may still start it (it first waits for one
    /// that is stopping, and lists it as stopped until then).
    pub fn still_entering(&self, but: Option<&str>) -> Result<Option<String>, String> {
        let unknown = |error| format!("Couldn't tell what WSL is still doing: {error}");
        let files = match std::fs::read_dir(&self.entering) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(unknown(error)),
        };
        let mut entering = None;
        for file in files {
            let file = file.map_err(unknown)?;
            let name = file.file_name().to_string_lossy().split('.').next().unwrap_or_default().to_string();
            if !held::released(&file.path()) && Some(name.as_str()) != but {
                entering = Some(name);
            }
        }
        Ok(entering)
    }

    /// Makes the machine: downloads Debian the first time, imports it as the
    /// machine's own distribution and finishes it (`finish`). Leaves it
    /// stopped, as Lima's create does.
    /// The machine goes in `base` (a `Drive`'s), or with the app's data.
    pub fn create(&self, name: &str, port: u16, base: Option<&Path>) -> Result<(), String> {
        let base = base.unwrap_or(&self.home);
        let layer = self.debian(base)?;
        let folder = base.join(name);
        std::fs::create_dir_all(&folder).map_err(|error| format!("Couldn't make the machine's folder: {error}"))?;
        let (folder, layer) = (folder.to_string_lossy().into_owned(), layer.to_string_lossy().into_owned());
        self.run(&["--import", &distro(name), &folder, &layer, "--version", "2"])?;
        self.finish(name, port)
    }

    /// What an imported machine needs before its first start: systemd, its
    /// settings, and the setup script for `port`. Until all of it is done the
    /// machine can't start, so a Start runs this again (local::start). Leaves it
    /// stopped even when it fails: its settings apply from its next start, and
    /// one that isn't finished mustn't be the one that runs.
    pub fn finish(&self, name: &str, port: u16) -> Result<(), String> {
        let first_boot = format!("{FIRST_BOOT}{}", write_file("/etc/wsl.conf", WSL_CONF, 0o644));
        let finished = self
            .script(name, &first_boot, SETUP_WITHIN)
            .and_then(|_| self.script(name, &setup_files(port), Duration::from_secs(60)));
        let stopped = self.stop(name);
        finished.and(stopped)
    }

    /// Debian's root filesystem, downloaded once per drive (on the one the
    /// machine goes on, `base`'s) and checked against its digest.
    fn debian(&self, base: &Path) -> Result<PathBuf, String> {
        let cache = if base == self.home { self.cache.clone() } else { base.join("download") };
        let file = cache.join(format!("debian-13-{}.tar.gz", &DEBIAN_LAYER[..12]));
        if digest_of(&file).as_deref() == Some(DEBIAN_LAYER) {
            return Ok(file);
        }
        std::fs::create_dir_all(&cache).map_err(|error| format!("Couldn't make a folder for Linux: {error}"))?;
        let partial = file.with_extension("part");
        download_layer(&partial).map_err(|error| format!("Couldn't download Linux: {error}"))?;
        let digest = digest_of(&partial);
        if digest.as_deref() != Some(DEBIAN_LAYER) {
            let _ = std::fs::remove_file(&partial);
            return Err("The Linux download didn't match what was expected. Try again.".into());
        }
        std::fs::rename(&partial, &file).map_err(|error| format!("Couldn't keep the Linux download: {error}"))?;
        Ok(file)
    }

    /// Starts the machine and waits until its setup has run (the first start
    /// installs Docker). A process of the app's keeps it running: WSL stops a
    /// distribution nobody is attached to.
    pub fn start(&self, name: &str) -> Result<(), String> {
        self.keep_running(name)?;
        self.set_up(name)
    }

    /// Runs the machine's setup script and waits for it: all of a start but
    /// keeping the machine running.
    pub fn set_up(&self, name: &str) -> Result<(), String> {
        self.script(name, START, SETUP_WITHIN).map(|_| ())
    }

    /// A wsl.exe that sleeps in the machine until it stops; it outlives the app,
    /// so the workspace keeps running when the app quits, as on a Mac.
    fn keep_running(&self, name: &str) -> Result<(), String> {
        let distro = distro(name);
        let mut command = self.command(&["--distribution", &distro, "--user", "root", "--exec", "/bin/sleep", "infinity"]);
        command.stdout(Stdio::null());
        self.enter(name, command).map(drop)
    }

    /// The app doesn't size a machine on Windows (WSL's processors and memory
    /// are shared by all its distributions); the start screen never offers it.
    pub fn resize(&self, _name: &str) -> Result<(), String> {
        Err("Resize isn't available on Windows: processors and memory are WSL's own settings.".into())
    }

    /// Gives a machine made by an older version the current setup script, run
    /// from its next start.
    pub fn reprovision(&self, name: &str, port: u16) -> Result<(), String> {
        let script = format!("{}systemctl daemon-reload 2>/dev/null || true\n", setup_files(port));
        self.script(name, &script, Duration::from_secs(120)).map(|_| ())
    }

    /// Ends the machine, never starting it: nothing to do when it's stopped.
    /// WSL 2.6.2 and later shut systemd down first (`systemctl poweroff`, with
    /// ten seconds for it), which stops Docker and Möbius in turn; an older one
    /// ends them at once.
    pub fn stop(&self, name: &str) -> Result<(), String> {
        self.run(&["--terminate", &distro(name)]).map(|_| ())
    }

    /// Deletes the machine and its disk: the workspace's data goes with it.
    /// Its folder goes only once WSL no longer has the machine: unregistered
    /// now, or surely not listed (a list that failed is an error, and nothing
    /// is deleted).
    pub fn delete(&self, name: &str) -> Result<(), String> {
        if self.machines()?.machines.contains_key(name) {
            self.run(&["--unregister", &distro(name)])?;
        }
        let Some(folder) = self.folder_of(name) else { return Ok(()) };
        match std::fs::remove_dir_all(folder) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("Couldn't delete the machine's folder: {error}"))
            }
            _ => Ok(()),
        }
    }

    /// Runs a command as root inside a machine and returns what it printed,
    /// giving up after `within`. A stopped machine is started by this.
    pub fn as_root_within(&self, name: &str, command: &[&str], within: Duration) -> Result<String, String> {
        let line: Vec<String> = command.iter().map(|arg| quote(arg)).collect();
        self.script(name, &format!("exec {}\n", line.join(" ")), within)
    }

    /// Every machine of the app's, by name, and whether it runs. Sizes are
    /// never given: Resize isn't offered on Windows. `--all` also lists the
    /// ones WSL is still importing or removing, which it otherwise leaves out.
    pub fn machines(&self) -> Result<Listing, String> {
        let all = self.names(&["--list", "--all", "--quiet"], says_none_installed)?;
        let running = self.names(&["--list", "--running", "--quiet"], says_without_an_error)?;
        Ok(listing(&all, &running))
    }

    /// Names wsl.exe lists, as it printed them. Some versions fail when there
    /// are none, which `says_none` tells from what they said; any other
    /// failure is an error, never an empty list.
    fn names(&self, args: &[&str], says_none: fn(&str) -> bool) -> Result<String, String> {
        let output = self.command(args).output().map_err(|error| format!("Couldn't run WSL: {error}"))?;
        let (stdout, stderr) = (decode(&output.stdout), decode(&output.stderr));
        if output.status.success() {
            Ok(stdout)
        } else if says_none(&format!("{stdout}\n{stderr}")) {
            Ok(String::new())
        } else {
            Err(format!("WSL couldn't list its machines. {}", failure_message(&stdout, &stderr)))
        }
    }

    /// Whether the machine exists: listed by WSL, or its folder is still there.
    pub fn has(&self, name: &str) -> Result<bool, String> {
        if self.machines()?.machines.contains_key(name) {
            return Ok(true);
        }
        Ok(self.folder_of(name).is_some())
    }

    /// Where machine `name`'s folder is: with the app's data, or in the
    /// workspaces folder of a drive it was made on. None when it's nowhere.
    fn folder_of(&self, name: &str) -> Option<PathBuf> {
        let mut bases = vec![self.home.clone()];
        bases.extend(disk::fixed_roots().iter().map(|root| root.join(WORKSPACES_FOLDER)));
        bases.into_iter().map(|base| base.join(name)).find(|folder| std::fs::symlink_metadata(folder).is_ok())
    }

    /// This computer's own drives (not USB sticks or network drives), with
    /// their free space and where a workspace on each would go.
    pub fn drives(&self) -> Vec<Drive> {
        disk::fixed_roots()
            .iter()
            .filter_map(|root| {
                let free_gib = disk::free_bytes(root)? >> 30;
                Some(Drive::on(root, free_gib, &self.home))
            })
            .collect()
    }
}

/// A drive a workspace may go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    /// As Windows names it: "D:".
    pub name: String,
    pub free_gib: u64,
    /// Where a workspace's machine goes on it: with the app's data on that
    /// data's own drive, in `WORKSPACES_FOLDER` on any other.
    pub base: PathBuf,
}

impl Drive {
    fn on(root: &Path, free_gib: u64, home: &Path) -> Self {
        let name = drive_name(root).unwrap_or_else(|| root.display().to_string());
        let base = if drive_name(home).is_some_and(|home_drive| home_drive.eq_ignore_ascii_case(&name)) {
            home.to_path_buf()
        } else {
            root.join(WORKSPACES_FOLDER)
        };
        Drive { name, free_gib, base }
    }
}

/// The drive a path is on, as Windows names it ("C:"); None for a path
/// without a drive letter. Read from the text, so it's the same everywhere.
pub fn drive_name(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => Some(format!("{}:", letter.to_ascii_uppercase())),
        _ => None,
    }
}

/// WSL's name for machine `name`.
fn distro(name: &str) -> String {
    format!("{PREFIX}{name}")
}

/// The app's machines in wsl.exe's lists of names (all, and those running).
fn listing(all: &str, running: &str) -> Listing {
    let ours = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|line| line.trim().trim_start_matches('*').trim().strip_prefix(PREFIX).map(str::to_string))
            .filter(|name| !name.is_empty())
            .collect()
    };
    let running = ours(running);
    let mut listing = Listing::default();
    for name in ours(all) {
        let machine = if running.contains(&name) { Machine::Running } else { Machine::Stopped };
        listing.machines.insert(name, machine);
    }
    listing
}

/// Whether a list that failed says WSL has no distributions. The message is in
/// the computer's language, but the commands it suggests never are (Locked in
/// WSL's Resources.resw); older versions point to the Store instead.
fn says_none_installed(said: &str) -> bool {
    said.contains("--list --online") || said.contains("aka.ms/wslstore")
}

/// Whether a list of the running ones that failed says, in whatever language,
/// that none runs: it said something, and not an error, which WSL always gives
/// with its code ("Error code: Wsl/Service/...").
fn says_without_an_error(said: &str) -> bool {
    !said.trim().is_empty() && !said.contains("Wsl/")
}

/// The setup script for `port` and the unit that runs it, written into the machine.
fn setup_files(port: u16) -> String {
    let script = super::machine::provision_script(port);
    format!(
        "set -eu\ninstall -d /usr/local/sbin /etc/systemd/system\n{}{}",
        write_file("/usr/local/sbin/mobius-provision", &script, 0o755),
        write_file("/etc/systemd/system/mobius-provision.service", PROVISION_UNIT, 0o644)
    )
}

/// Shell lines that write `content` to `path`, carried as base64 so no
/// character in it is read by the shell.
fn write_file(path: &str, content: &str, mode: u32) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(content);
    format!("printf '%s' '{encoded}' | base64 -d > {path}.new\nchmod {mode:o} {path}.new\nmv {path}.new {path}\n")
}

/// One argument for sh, in single quotes.
fn quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', r"'\''"))
}

/// wsl.exe prints UTF-16 unless WSL_UTF8 is honoured (older versions don't):
/// either is read.
fn decode(bytes: &[u8]) -> String {
    let utf16 = bytes.len() >= 2 && bytes.len() % 2 == 0 && bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count() * 2 >= bytes.len() / 2;
    let text = if utf16 {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.trim_start_matches('\u{feff}').replace('\r', "")
}

/// What went wrong, in WSL's words: the last line it printed (it prints some
/// errors on its output, not its error stream).
fn failure_message(stdout: &str, stderr: &str) -> String {
    let last = |text: &str| text.lines().rev().find(|line| !line.trim().is_empty()).map(|line| line.trim().to_string());
    last(stderr).or_else(|| last(stdout)).unwrap_or_else(|| "WSL stopped without saying why.".into())
}

/// Why WSL wasn't added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    /// The person said No in Windows' prompt (or closed it): nothing changed.
    #[cfg_attr(not(windows), allow(dead_code))]
    Declined,
    /// It ran and didn't finish, in WSL's words when it left any.
    Failed(String),
}

/// What cmd.exe runs as administrator: the installer, saying things in UTF-8
/// (an elevated program doesn't get this app's environment, so WSL_UTF8 is
/// set in it) into `log`. `/s` keeps the quotes inside exactly as written.
fn install_command_line(wsl: &Path, log: &Path) -> String {
    format!(
        "/d /s /c \"set WSL_UTF8=1&& \"{}\" --install --no-distribution > \"{}\" 2>&1\"",
        wsl.display(),
        log.display()
    )
}

/// What cmd.exe runs as administrator to remove WSL, each step whatever the
/// one before it said, all of it into `log`.
fn remove_command_line(wsl: &Path, dism: &Path, log: &Path) -> String {
    let (wsl, dism) = (wsl.display(), dism.display());
    format!(
        "/d /s /c \"(set WSL_UTF8=1& \"{wsl}\" --shutdown & \"{wsl}\" --uninstall & \"{dism}\" /online /disable-feature /featurename:VirtualMachinePlatform /norestart & \"{dism}\" /online /disable-feature /featurename:Microsoft-Windows-Subsystem-Linux /norestart) > \"{}\" 2>&1\"",
        log.display()
    )
}

/// What PowerShell is asked (`Wsl::probe`): CIM answers without
/// administrator rights. Optional features' InstallState is 1 when on, 2 when
/// off, 3 when absent.
const PROBE: &str = r#"$ErrorActionPreference = 'SilentlyContinue'
function State($name) { (Get-CimInstance Win32_OptionalFeature -Filter "Name='$name'").InstallState }
[pscustomobject]@{
  build = [int](Get-CimInstance Win32_OperatingSystem).BuildNumber
  vmp = State 'VirtualMachinePlatform'
  wslFeature = State 'Microsoft-Windows-Subsystem-Linux'
  hypervisor = (Get-CimInstance Win32_ComputerSystem).HypervisorPresent
  firmware = (Get-CimInstance Win32_Processor | Select-Object -First 1).VirtualizationFirmwareEnabled
  restart = Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending'
} | ConvertTo-Json -Compress"#;

/// What this PC has of what WSL needs (`Wsl::probe`); None where it couldn't be told.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    pub build: Option<u32>,
    /// Virtual Machine Platform's InstallState: 1 on, 2 off, 3 absent.
    pub vmp: Option<u32>,
    /// The Windows Subsystem for Linux feature's InstallState (the older,
    /// built-in WSL; the WSL program doesn't need it).
    pub wsl_feature: Option<u32>,
    /// A hypervisor already runs (then the firmware's answer reads false).
    pub hypervisor: Option<bool>,
    /// Virtualization is turned on in the PC's firmware.
    pub firmware: Option<bool>,
    /// Windows waits for a restart to finish turning features on or off.
    pub restart: Option<bool>,
    /// The WSL program answers (`wsl --version`).
    #[serde(skip)]
    pub program: bool,
    /// Free space on Windows' own drive, where WSL installs.
    #[serde(skip)]
    pub system_free_gib: Option<u64>,
}

/// PowerShell's answer: its last line, as JSON. A build of 0 is one it
/// couldn't read.
fn parse_probe(said: &str) -> Option<Probe> {
    let line = said.lines().rev().find(|line| line.trim_start().starts_with('{'))?;
    let mut probe: Probe = serde_json::from_str(line.trim()).ok()?;
    probe.build = probe.build.filter(|build| *build > 0);
    Some(probe)
}

/// WSL's settings with its swap file at `swap`, or None when they already
/// say where it goes. The path is written with each backslash doubled, as
/// WSL's settings read them.
fn with_swap_file(config: &str, swap: &Path) -> Option<String> {
    let mut in_wsl2 = false;
    let mut wsl2_at = None;
    for (index, line) in config.lines().enumerate() {
        let line = line.trim();
        if line.starts_with('[') {
            in_wsl2 = line.eq_ignore_ascii_case("[wsl2]");
            if in_wsl2 {
                wsl2_at = Some(index);
            }
        } else if in_wsl2 && line.split('=').next().is_some_and(|key| key.trim().eq_ignore_ascii_case("swapfile")) {
            return None;
        }
    }
    let setting = format!("swapfile={}", swap.display().to_string().replace('\\', "\\\\"));
    let mut lines: Vec<String> = config.lines().map(str::to_string).collect();
    match wsl2_at {
        Some(index) => lines.insert(index + 1, setting),
        None => {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[wsl2]".into());
            lines.push(setting);
        }
    }
    Some(lines.join("\r\n") + "\r\n")
}

/// The installer's last words, or its exit code when it left none.
fn install_failure(said: &str, code: u32) -> String {
    last_line(said).unwrap_or_else(|| format!("WSL's installer stopped with code {code:#x}."))
}

fn last_line(said: &str) -> Option<String> {
    said.lines().rev().map(str::trim).find(|line| !line.is_empty()).map(str::to_string)
}

/// This computer's drives, and how much each has free.
#[cfg(windows)]
mod disk {
    use std::{
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
    };

    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};

    /// GetDriveTypeW's answer for a drive inside the computer.
    const DRIVE_FIXED: u32 = 3;

    /// The roots of the computer's own drives ("C:\\", "D:\\"), in letter order:
    /// not removable, network or optical ones, which can go away.
    pub fn fixed_roots() -> Vec<PathBuf> {
        // SAFETY: takes nothing and returns a bit per drive letter.
        let letters = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|bit| letters & (1 << bit) != 0)
            .map(|bit| format!("{}:\\", char::from(b'A' + bit)))
            .filter(|root| {
                let wide: Vec<u16> = std::ffi::OsStr::new(root).encode_wide().chain(Some(0)).collect();
                // SAFETY: a NUL-terminated root that outlives the call.
                unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED }
            })
            .map(PathBuf::from)
            .collect()
    }

    /// What the person may still write on the disk holding `path` (quotas count).
    pub fn free_bytes(path: &Path) -> Option<u64> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        // SAFETY: `wide` is a NUL-terminated path that outlives the call; the
        // totals not asked for may be null.
        let read = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (read != 0).then_some(free)
    }
}

/// Only Windows is asked (WSL exists only there).
#[cfg(not(windows))]
mod disk {
    pub fn fixed_roots() -> Vec<std::path::PathBuf> {
        Vec::new()
    }

    pub fn free_bytes(_: &std::path::Path) -> Option<u64> {
        None
    }
}

/// A file that is in use for as long as the program it was given to runs,
/// whether or not the app that ran it still does.
#[cfg(windows)]
mod held {
    use std::{fs::File, io, os::windows::fs::OpenOptionsExt, path::Path};

    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    /// Makes the file. It can't be deleted while any handle to it is open, the
    /// program's own included (no FILE_SHARE_DELETE).
    pub fn create(path: &Path) -> io::Result<File> {
        File::options().write(true).create_new(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(path)
    }

    /// Deletes the file unless it's still in use; whether it's gone.
    pub fn released(path: &Path) -> bool {
        std::fs::remove_file(path).map_or_else(|error| error.kind() == io::ErrorKind::NotFound, |()| true)
    }
}

/// The same with a lock, which the program shares with its file: elsewhere a
/// file in use can be deleted.
#[cfg(not(windows))]
mod held {
    use std::{fs::File, io, os::fd::AsRawFd, path::Path};

    extern "C" {
        fn flock(file: i32, operation: i32) -> i32;
    }
    /// LOCK_EX | LOCK_NB
    const LOCK_NOW: i32 = 2 | 4;

    fn lock(file: &File) -> io::Result<()> {
        // SAFETY: takes an open file and a number.
        match unsafe { flock(file.as_raw_fd(), LOCK_NOW) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn create(path: &Path) -> io::Result<File> {
        let file = File::create_new(path)?;
        lock(&file).map(|()| file)
    }

    pub fn released(path: &Path) -> bool {
        match File::open(path) {
            Ok(file) => lock(&file).is_ok() && std::fs::remove_file(path).is_ok(),
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        }
    }
}

/// Runs cmd.exe as administrator, which Windows asks the person about first.
#[cfg(windows)]
mod elevated {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED},
        System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
        UI::{
            Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
            WindowsAndMessaging::SW_HIDE,
        },
    };

    use super::InstallError;

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text).encode_wide().chain(Some(0)).collect()
    }

    /// cmd.exe from System32 with `parameters`, hidden; its exit code once it ends.
    pub fn run_hidden(parameters: &str) -> Result<u32, InstallError> {
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let (verb, file, parameters) = (wide("runas"), wide(&format!(r"{system}\System32\cmd.exe")), wide(parameters));
        // SAFETY: a zeroed SHELLEXECUTEINFOW is its documented empty value; the
        // strings outlive the call, and the process handle is closed once read.
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = parameters.as_ptr();
            info.nShow = SW_HIDE;
            if ShellExecuteExW(&mut info) == 0 {
                let error = GetLastError();
                return Err(if error == ERROR_CANCELLED {
                    InstallError::Declined
                } else {
                    InstallError::Failed(format!("Windows couldn't start WSL's installer (error {error})."))
                });
            }
            if info.hProcess.is_null() {
                return Err(InstallError::Failed("Windows started WSL's installer but didn't say how it went.".into()));
            }
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 1u32;
            let read = GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess);
            if read == 0 {
                return Err(InstallError::Failed("WSL's installer ended without saying how it went.".into()));
            }
            Ok(code)
        }
    }
}

/// Only Windows has WSL.
#[cfg(not(windows))]
mod elevated {
    use super::InstallError;

    pub fn run_hidden(_: &str) -> Result<u32, InstallError> {
        Err(InstallError::Failed("WSL exists only on Windows.".into()))
    }
}

/// Restarts Windows now, as the Start menu's Restart does: programs with
/// unsaved work may still hold it up (`/t 0` doesn't force them).
pub fn restart_windows() -> Result<(), String> {
    let mut command = Command::new("shutdown.exe");
    command.args(["/r", "/t", "0"]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(_) | Err(_) => Err("Windows didn't restart. Restart it from the Start menu, then open Möbius again.".into()),
    }
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// Waits for `child` for as long as `within`; it goes on after that.
fn wait_within(child: &mut Child, within: Duration) -> Result<std::process::ExitStatus, String> {
    let deadline = Instant::now() + within;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(100)),
            Ok(None) => return Err(format!("No answer within {} seconds.", within.as_secs())),
            Err(error) => return Err(format!("Couldn't follow WSL: {error}")),
        }
    }
}

/// The file's SHA-256, or None when it can't be read.
fn digest_of(file: &Path) -> Option<String> {
    let mut reader = std::fs::File::open(file).ok()?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut reader, &mut hasher).ok()?;
    Some(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Downloads Debian's layer from Docker Hub, which wants a token even for a
/// public image; the blob itself comes from its CDN.
fn download_layer(to: &Path) -> Result<(), String> {
    #[derive(serde::Deserialize)]
    struct Token {
        token: String,
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30 * 60))
        .build()
        .map_err(|error| error.to_string())?;
    let token: Token = client
        .get(format!(
            "https://auth.docker.io/token?service=registry.docker.io&scope=repository:{DEBIAN_REPOSITORY}:pull"
        ))
        .send()
        .and_then(|response| response.error_for_status())
        .and_then(|response| response.json())
        .map_err(|error| error.to_string())?;
    let mut response = client
        .get(format!("https://registry-1.docker.io/v2/{DEBIAN_REPOSITORY}/blobs/sha256:{DEBIAN_LAYER}"))
        .bearer_auth(token.token)
        .send()
        .and_then(|response| response.error_for_status())
        .map_err(|error| error.to_string())?;
    let mut file = std::fs::File::create(to).map_err(|error| error.to_string())?;
    let copied = response.copy_to(&mut file).map_err(|error| error.to_string())?;
    if copied != DEBIAN_LAYER_SIZE {
        return Err(format!("it stopped after {copied} of {DEBIAN_LAYER_SIZE} bytes"));
    }
    file.flush().map_err(|error| error.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A Wsl whose wsl.exe is the shell script `body`, in a folder of its own.
    /// Held with `lima::tests::running_scripts`, as any test that runs a script.
    #[cfg(unix)]
    pub(crate) fn stand_in(name: &str, body: &str) -> Wsl {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mobius-wsl-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wsl = dir.join("wsl.exe");
        std::fs::write(&wsl, format!("#!/bin/sh\nhere='{}'\n{body}\n", dir.display())).unwrap();
        std::fs::set_permissions(&wsl, std::fs::Permissions::from_mode(0o755)).unwrap();
        Wsl::new(wsl, dir.join("machines"), dir.join("cache"))
    }

    /// The same WSL, as the app has it after it was closed and opened again.
    #[cfg(unix)]
    pub(crate) fn reopened(wsl: &Wsl) -> Wsl {
        Wsl::new(wsl.wsl.clone(), wsl.home.clone(), wsl.cache.clone())
    }

    /// Where a stand-in that keeps what it's asked keeps it.
    #[cfg(unix)]
    pub(crate) fn calls(wsl: &Wsl) -> PathBuf {
        wsl.wsl.with_file_name("calls")
    }

    #[cfg(unix)]
    #[test]
    fn a_start_that_failed_may_still_start_its_machine_until_its_wsl_exe_ends() {
        let _running = super::super::lima::tests::running_scripts();
        // The setup fails at once; the wsl.exe that keeps the machine running
        // is still waiting for WSL.
        let wsl = stand_in(
            "start-left",
            r#"case "$*" in *sleep*) for _ in $(seq 200); do [ -e "$here/settle" ] && exit; sleep 0.05; done ;; *) exit 1 ;; esac"#,
        );
        assert_eq!(wsl.still_entering(None), Ok(None));
        assert!(wsl.start("m-1").is_err());
        assert_eq!(wsl.still_entering(None), Ok(Some("m-1".into())));
        assert_eq!(reopened(&wsl).still_entering(Some("m-2")), Ok(Some("m-1".into())));
        // It isn't in its own way.
        assert_eq!(wsl.still_entering(Some("m-1")), Ok(None));
        std::fs::write(wsl.wsl.with_file_name("settle"), "").unwrap();
        for _ in 0..100 {
            if wsl.still_entering(None) == Ok(None) {
                // Nothing is kept of it.
                assert_eq!(std::fs::read_dir(&wsl.entering).unwrap().count(), 0);
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("its wsl.exe ended");
    }

    /// Also run on Windows, whose own rules for files in use are what counts.
    #[test]
    fn a_file_given_to_a_program_is_in_use_until_that_program_ends() {
        let dir = std::env::temp_dir().join(format!("mobius-held-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m-1.0");
        // A program that runs until its input ends.
        let mut command = Command::new(if cfg!(windows) { "findstr" } else { "grep" });
        command.arg("x").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(held::create(&path).unwrap());
        assert!(held::create(&path).is_err());
        let mut child = command.spawn().unwrap();
        drop(command);
        assert!(!held::released(&path));
        assert!(path.exists() && std::fs::read(&path).is_ok());
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(held::released(&path));
        assert!(!path.exists());
        std::fs::remove_dir(&dir).unwrap();
    }

    /// A machine's folder with its disk in it, as an import leaves it.
    #[cfg(unix)]
    fn with_disk(wsl: &Wsl, name: &str) -> PathBuf {
        let folder = wsl.home.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let disk = folder.join("ext4.vhdx");
        std::fs::write(&disk, "the workspace's data").unwrap();
        disk
    }

    /// A wsl.exe that keeps what it's asked in `calls` and each script it's
    /// given in `scripts`, and whose first package fetch fails.
    #[cfg(unix)]
    const FIRST_FETCH_FAILS: &str = r#"echo "$*" >> "$here/calls"
case "$*" in *"/bin/sh -s") ;; *) exit 0 ;; esac
script=$(cat)
echo "$script" >> "$here/scripts"
case "$script" in *"apt-get update"*)
  [ -e "$here/online" ] || { echo "Temporary failure resolving 'deb.debian.org'" >&2; exit 100; } ;;
esac"#;

    #[cfg(unix)]
    #[test]
    fn a_first_boot_that_failed_after_the_import_is_finished_by_running_it_again() {
        let _running = super::super::lima::tests::running_scripts();
        let wsl = stand_in("first-boot", FIRST_FETCH_FAILS);
        let said = |file: &str| std::fs::read_to_string(wsl.wsl.with_file_name(file)).unwrap_or_default();
        // As after a successful import, with no connection.
        assert_eq!(wsl.finish("m-1", 41234), Err("Temporary failure resolving 'deb.debian.org'".into()));
        assert!(!said("scripts").contains("mobius-provision"));
        // It isn't left running.
        assert_eq!(said("calls").lines().last(), Some("--terminate Mobius-m-1"));
        // Back online: the whole first boot, its settings and its setup script.
        std::fs::write(wsl.wsl.with_file_name("online"), "").unwrap();
        assert_eq!(wsl.finish("m-1", 41234), Ok(()));
        let scripts = said("scripts");
        assert_eq!(scripts.matches("apt-get update").count(), 2);
        assert!(scripts.contains("/etc/wsl.conf") && scripts.contains("/usr/local/sbin/mobius-provision"));
        assert_eq!(said("calls").lines().last(), Some("--terminate Mobius-m-1"));
    }

    #[cfg(unix)]
    #[test]
    fn a_list_that_failed_deletes_nothing() {
        let _running = super::super::lima::tests::running_scripts();
        // Silent, or with a reason: either way it isn't "no distributions".
        for (name, says) in [("list-silent", ""), ("list-error", "echo 'Error code: Wsl/Service/E_UNEXPECTED'")] {
            let wsl = stand_in(name, &format!("echo \"$*\" >> \"$here/calls\"\n{says}\nexit 255"));
            let disk = with_disk(&wsl, "m-1");
            assert!(wsl.has("m-1").unwrap_err().starts_with("WSL couldn't list its machines."));
            assert!(wsl.delete("m-1").is_err());
            assert!(disk.exists());
            let calls = std::fs::read_to_string(wsl.wsl.with_file_name("calls")).unwrap();
            assert!(!calls.contains("--unregister"), "{calls}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_goes_once_wsl_no_longer_has_the_machine() {
        let _running = super::super::lima::tests::running_scripts();
        // Not listed: an empty list, or a version that fails to say there are none.
        let none = "echo \"Keine Distributionen. 'wsl.exe --list --online'\"\nexit 255";
        for (name, says) in [("list-empty", "exit 0"), ("list-none", none)] {
            let wsl = stand_in(name, says);
            let disk = with_disk(&wsl, "m-1");
            assert_eq!(wsl.has("m-1"), Ok(true));
            assert_eq!(wsl.delete("m-1"), Ok(()));
            assert!(!disk.exists());
            assert_eq!(wsl.has("m-1"), Ok(false));
        }
        // Still registered, and WSL refuses to unregister it: its disk stays.
        let listed = "case \"$*\" in\n--list*) echo Mobius-m-1 ;;\n*) echo 'Error code: Wsl/Service/E_ACCESSDENIED'; exit 255 ;;\nesac";
        let wsl = stand_in("unregister-fails", listed);
        let disk = with_disk(&wsl, "m-1");
        assert!(wsl.delete("m-1").is_err());
        assert!(disk.exists());
    }

    #[test]
    fn none_running_is_told_from_an_error_in_any_language() {
        assert!(says_without_an_error("Es sind keine ausgeführten Distributionen vorhanden.\n"));
        assert!(!says_without_an_error("Schwerwiegender Fehler\nFehlercode: Wsl/Service/E_UNEXPECTED\n"));
        assert!(!says_without_an_error("\n"));
        assert!(!says_none_installed("Es sind keine ausgeführten Distributionen vorhanden.\n"));
    }

    #[test]
    fn only_the_apps_own_distributions_are_its_machines() {
        let all = "Ubuntu\nMobius-m-1a2b3c4d\n* Mobius-m-5e6f7a8b\ndocker-desktop\n\n";
        let running = "Mobius-m-1a2b3c4d\nUbuntu\n";
        let list = listing(all, running);
        assert_eq!(list.machines.len(), 2);
        assert_eq!(list.machines["m-1a2b3c4d"], Machine::Running);
        assert_eq!(list.machines["m-5e6f7a8b"], Machine::Stopped);
        // WSL's "no distributions" message, in any language, lists none.
        assert!(listing("Windows Subsystem for Linux has no installed distributions.\n", "").machines.is_empty());
        // Never a size: Resize isn't offered on Windows.
        assert!(list.sizes.is_empty());
    }

    #[test]
    fn wsl_output_is_read_as_utf16_or_utf8() {
        let utf16: Vec<u8> = "Mobius-m-1\r\nUbuntu\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&utf16), "Mobius-m-1\nUbuntu\n");
        assert_eq!(decode("Mobius-m-1\r\n".as_bytes()), "Mobius-m-1\n");
        let with_bom: Vec<u8> = "\u{feff}Möbius".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&with_bom), "Möbius");
        assert_eq!(decode(b""), "");
    }

    #[test]
    fn a_command_reaches_the_machine_word_for_word() {
        assert_eq!(quote("plain"), "'plain'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote("$HOME \"x\"\nnext"), "'$HOME \"x\"\nnext'");
    }

    #[test]
    fn files_are_written_whole_and_unread_by_the_shell() {
        let lines = write_file("/etc/x", "a 'b' $c\n`d`\\", 0o644);
        assert!(lines.contains("base64 -d > /etc/x.new"));
        assert!(lines.contains("chmod 644 /etc/x.new"));
        assert!(lines.ends_with("mv /etc/x.new /etc/x\n"));
        assert!(!lines.contains('$') && !lines.contains('`'));
        let encoded = lines.split('\'').nth(3).unwrap();
        let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        assert_eq!(decoded, b"a 'b' $c\n`d`\\");
    }

    #[test]
    fn the_machine_runs_systemd_and_doesnt_open_windows_by_itself() {
        assert!(WSL_CONF.contains("[boot]\nsystemd=true"));
        assert!(WSL_CONF.contains("[automount]\nenabled=false\nmountFsTab=false"));
        assert!(WSL_CONF.contains("[interop]\nenabled=false\nappendWindowsPath=false"));
    }

    #[test]
    fn every_start_runs_the_current_setup_script() {
        let files = setup_files(41234);
        assert!(files.contains("/usr/local/sbin/mobius-provision"));
        assert!(PROVISION_UNIT.contains("ExecStart=/usr/local/sbin/mobius-provision"));
        assert!(START.contains("systemctl start mobius-provision.service"));
        // The script itself is the Mac's, with this workspace's port.
        let encoded = files.lines().find(|line| line.contains("mobius-provision.new")).unwrap();
        let encoded = encoded.split('\'').nth(3).unwrap();
        let script = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(encoded).unwrap()).unwrap();
        assert_eq!(script, super::super::machine::provision_script(41234));
    }

    #[test]
    fn the_installer_runs_with_its_paths_quoted_and_its_words_kept() {
        let line = install_command_line(
            Path::new(r"C:\Windows\System32\wsl.exe"),
            Path::new(r"C:\Users\Ana & Bo\AppData\Local\m\cache\wsl-install.log"),
        );
        // cmd.exe /s takes off only the outer quotes: each path stays quoted,
        // so a space or & in the person's folder name stays part of the path.
        assert_eq!(
            line,
            r#"/d /s /c "set WSL_UTF8=1&& "C:\Windows\System32\wsl.exe" --install --no-distribution > "C:\Users\Ana & Bo\AppData\Local\m\cache\wsl-install.log" 2>&1""#
        );
    }

    #[test]
    fn after_the_restart_the_last_installs_words_are_kept_until_wsl_is_ready() {
        let dir = std::env::temp_dir().join(format!("mobius-wsl-last-install-{}", std::process::id()));
        let wsl = Wsl::new(PathBuf::from("wsl.exe"), dir.join("machines"), dir.join("cache"));
        assert_eq!(wsl.last_install(), None);
        std::fs::create_dir_all(dir.join("cache")).unwrap();
        let said: Vec<u8> = "Installing…\r\nThere is not enough space on the disk.\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(wsl.install_log(), said).unwrap();
        assert_eq!(wsl.last_install().as_deref(), Some("There is not enough space on the disk."));
        std::fs::write(wsl.install_log(), "").unwrap();
        assert_eq!(wsl.last_install().as_deref(), Some("Its installer left no message."));
        wsl.forget_install();
        assert_eq!(wsl.last_install(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_workspace_goes_with_the_apps_data_on_its_drive_and_in_its_own_folder_elsewhere() {
        let home = Path::new(r"C:\Users\sam\AppData\Local\you.mobius.desktop\machines");
        let c = Drive::on(Path::new(r"C:\"), 3, home);
        assert_eq!((c.name.as_str(), c.base.as_path()), ("C:", home));
        let d = Drive::on(Path::new(r"D:\"), 120, home);
        assert_eq!((d.name.as_str(), d.free_gib), ("D:", 120));
        assert_eq!(d.base, Path::new(r"D:\").join(WORKSPACES_FOLDER));
    }

    #[test]
    fn removing_runs_every_step_whatever_the_last_said_and_keeps_its_words() {
        let line = remove_command_line(
            Path::new(r"C:\Windows\System32\wsl.exe"),
            Path::new(r"C:\Windows\System32\dism.exe"),
            Path::new(r"C:\Users\Ana & Bo\cache\wsl-remove.log"),
        );
        assert!(line.starts_with("/d /s /c \"(set WSL_UTF8=1& "));
        assert!(line.contains(r#""C:\Windows\System32\wsl.exe" --shutdown & "C:\Windows\System32\wsl.exe" --uninstall & "#));
        assert!(line.contains("/featurename:VirtualMachinePlatform /norestart & "));
        assert!(line.contains("/featurename:Microsoft-Windows-Subsystem-Linux /norestart)"));
        assert!(line.ends_with(r#") > "C:\Users\Ana & Bo\cache\wsl-remove.log" 2>&1""#));
    }

    #[test]
    fn what_windows_says_of_wsl_is_read_and_what_it_couldnt_tell_stays_unknown() {
        let said = "WARNING: something\n{\"build\":22631,\"vmp\":2,\"wslFeature\":null,\"hypervisor\":false,\"firmware\":true,\"restart\":false}\n";
        let probe = parse_probe(said).unwrap();
        assert_eq!(
            probe,
            Probe { build: Some(22631), vmp: Some(2), hypervisor: Some(false), firmware: Some(true), restart: Some(false), ..Probe::default() }
        );
        assert_eq!(parse_probe("{\"build\":0}").unwrap().build, None);
        assert_eq!(parse_probe("Get-CimInstance : Access denied"), None);
    }

    #[test]
    fn the_swap_file_goes_on_the_chosen_drive_unless_the_person_put_it_somewhere() {
        let swap = Path::new(r"D:\Mobius workspaces\wsl-swap.vhdx");
        assert_eq!(with_swap_file("", swap).unwrap(), "[wsl2]\r\nswapfile=D:\\\\Mobius workspaces\\\\wsl-swap.vhdx\r\n");
        assert_eq!(
            with_swap_file("[wsl2]\nmemory=8GB\n", swap).unwrap(),
            "[wsl2]\r\nswapfile=D:\\\\Mobius workspaces\\\\wsl-swap.vhdx\r\nmemory=8GB\r\n"
        );
        assert_eq!(
            with_swap_file("[experimental]\nsparseVhd=true", swap).unwrap(),
            "[experimental]\r\nsparseVhd=true\r\n\r\n[wsl2]\r\nswapfile=D:\\\\Mobius workspaces\\\\wsl-swap.vhdx\r\n"
        );
        assert_eq!(with_swap_file("[wsl2]\nswapFile = E:\\\\swap.vhdx\n", swap), None);
        // A swap file in another section isn't WSL 2's.
        assert!(with_swap_file("[other]\nswapfile=x\n", swap).is_some());
    }

    #[test]
    fn a_failed_install_says_the_installers_last_words_or_its_code() {
        assert_eq!(install_failure("Installing…\nThe virtual machine could not be started.\n\n", 1), "The virtual machine could not be started.");
        assert_eq!(install_failure("", 0x8007_0005), "WSL's installer stopped with code 0x80070005.");
    }

    #[test]
    fn a_failure_says_wsls_last_words() {
        assert_eq!(failure_message("", "first\nThe distribution was not found.\n\n"), "The distribution was not found.");
        assert_eq!(failure_message("Error code: Wsl/0x1\n", ""), "Error code: Wsl/0x1");
        assert_eq!(failure_message("", ""), "WSL stopped without saying why.");
    }
}
