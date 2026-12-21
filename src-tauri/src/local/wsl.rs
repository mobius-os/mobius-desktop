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
//! - Nothing of Windows is shared: its drives aren't mounted and Windows
//!   programs can't be run from inside (/etc/wsl.conf). The workspace's port
//!   reaches Windows through WSL's localhost forwarding, on loopback only.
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

/// Never a console window for wsl.exe (CREATE_NO_WINDOW).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Settings of every machine: systemd runs it, as on a server; Windows drives
/// aren't mounted and Windows programs can't be started from inside, so the
/// agent's root stays in the machine.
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
/// every WSL kernel has.
const FIRST_BOOT: &str = "set -eux
export DEBIAN_FRONTEND=noninteractive
rm -f /usr/sbin/policy-rc.d /etc/dpkg/dpkg.cfg.d/docker-apt-speedup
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
}

impl Wsl {
    pub fn new(wsl: PathBuf, home: PathBuf, cache: PathBuf) -> Self {
        Self { wsl, home, cache }
    }

    /// Whether this computer has WSL the app can use: the one from the
    /// Microsoft Store (`wsl --version` only exists there), which runs systemd.
    pub fn check(&self) -> Result<(), String> {
        let installed = self.wsl.is_file()
            && self.command(&["--version"]).output().is_ok_and(|output| output.status.success());
        if installed {
            Ok(())
        } else {
            Err("Hosting a workspace on this computer needs the Windows Subsystem for Linux. To add it, run “wsl --install --no-distribution” in PowerShell as administrator, restart Windows, then open Möbius again.".into())
        }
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
    /// `within`. A stopped machine is started by this.
    fn script(&self, name: &str, script: &str, within: Duration) -> Result<String, String> {
        let distro = distro(name);
        let mut command = self.command(&["--distribution", &distro, "--user", "root", "--exec", "/bin/sh", "-s"]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| format!("Couldn't run WSL: {error}"))?;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        if let Some(mut stdin) = child.stdin.take() {
            // A machine that can't start closes its input early: its reason is on stderr.
            let _ = stdin.write_all(script.as_bytes());
        }
        let status = wait_within(&mut child, within)?;
        let (stdout, stderr) = (decode(&stdout.join().unwrap_or_default()), decode(&stderr.join().unwrap_or_default()));
        if status.success() {
            Ok(stdout)
        } else {
            Err(failure_message(&stdout, &stderr))
        }
    }

    /// Makes the machine: downloads Debian the first time, imports it as the
    /// machine's own distribution, installs systemd and gives it the setup
    /// script for `port`. Leaves it stopped, as Lima's create does.
    pub fn create(&self, name: &str, port: u16) -> Result<(), String> {
        let layer = self.debian()?;
        let folder = self.home.join(name);
        std::fs::create_dir_all(&folder).map_err(|error| format!("Couldn't make the machine's folder: {error}"))?;
        let (folder, layer) = (folder.to_string_lossy().into_owned(), layer.to_string_lossy().into_owned());
        self.run(&["--import", &distro(name), &folder, &layer, "--version", "2"])?;
        let first_boot = format!("{FIRST_BOOT}{}", write_file("/etc/wsl.conf", WSL_CONF, 0o644));
        self.script(name, &first_boot, SETUP_WITHIN)?;
        self.script(name, &setup_files(port), Duration::from_secs(60))?;
        // Its settings (systemd) apply from its next start.
        self.stop(name)
    }

    /// Debian's root filesystem, downloaded once and checked against its digest.
    fn debian(&self) -> Result<PathBuf, String> {
        let file = self.cache.join(format!("debian-13-{}.tar.gz", &DEBIAN_LAYER[..12]));
        if digest_of(&file).as_deref() == Some(DEBIAN_LAYER) {
            return Ok(file);
        }
        std::fs::create_dir_all(&self.cache).map_err(|error| format!("Couldn't make a folder for Linux: {error}"))?;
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
        self.script(name, START, SETUP_WITHIN).map(|_| ())
    }

    /// A wsl.exe that sleeps in the machine until it stops; it outlives the app,
    /// so the workspace keeps running when the app quits, as on a Mac.
    fn keep_running(&self, name: &str) -> Result<(), String> {
        let distro = distro(name);
        let mut command = self.command(&["--distribution", &distro, "--user", "root", "--exec", "/bin/sleep", "infinity"]);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command.spawn().map(drop).map_err(|error| format!("Couldn't run WSL: {error}"))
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

    pub fn stop(&self, name: &str) -> Result<(), String> {
        self.run(&["--terminate", &distro(name)]).map(|_| ())
    }

    /// Deletes the machine and its disk: the workspace's data goes with it.
    pub fn delete(&self, name: &str) -> Result<(), String> {
        if self.machines()?.machines.contains_key(name) {
            self.run(&["--unregister", &distro(name)])?;
        }
        match std::fs::remove_dir_all(self.home.join(name)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("Couldn't delete the machine's folder: {error}"))
            }
            _ => Ok(()),
        }
    }

    /// Runs a command as root inside a machine and returns what it printed.
    pub fn as_root(&self, name: &str, command: &[&str]) -> Result<String, String> {
        self.as_root_within(name, command, Duration::from_secs(10 * 60))
    }

    pub fn as_root_within(&self, name: &str, command: &[&str], within: Duration) -> Result<String, String> {
        let line: Vec<String> = command.iter().map(|arg| quote(arg)).collect();
        self.script(name, &format!("exec {}\n", line.join(" ")), within)
    }

    /// Every machine of the app's, by name, and whether it runs. Sizes are
    /// never given: Resize isn't offered on Windows.
    pub fn machines(&self) -> Result<Listing, String> {
        let all = self.names(&["--list", "--quiet"])?;
        let running = self.names(&["--list", "--running", "--quiet"])?;
        Ok(listing(&all, &running))
    }

    /// Names wsl.exe lists, as it printed them. It fails when there are none
    /// (and says so in the computer's language): only not running at all is an error.
    fn names(&self, args: &[&str]) -> Result<String, String> {
        let output = self.command(args).output().map_err(|error| format!("Couldn't run WSL: {error}"))?;
        Ok(decode(&output.stdout))
    }

    /// Whether the machine exists: listed by WSL, or its folder is still there.
    pub fn has(&self, name: &str) -> Result<bool, String> {
        if self.machines()?.machines.contains_key(name) {
            return Ok(true);
        }
        match std::fs::symlink_metadata(self.home.join(name)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("Couldn't look for the machine's folder: {error}")),
        }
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

fn drain(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// Waits for `child`, killing it after `within`.
fn wait_within(child: &mut Child, within: Duration) -> Result<std::process::ExitStatus, String> {
    let deadline = Instant::now() + within;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("No answer within {} seconds.", within.as_secs()));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Couldn't follow WSL: {error}"));
            }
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
mod tests {
    use super::*;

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
    fn the_machine_shares_nothing_of_windows_and_runs_systemd() {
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
    fn a_failure_says_wsls_last_words() {
        assert_eq!(failure_message("", "first\nThe distribution was not found.\n\n"), "The distribution was not found.");
        assert_eq!(failure_message("Error code: Wsl/0x1\n", ""), "Error code: Wsl/0x1");
        assert_eq!(failure_message("", ""), "WSL stopped without saying why.");
    }
}
