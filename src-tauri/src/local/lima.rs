//! The Lima command line (`limactl`), which runs the Linux machines with the
//! computer's own virtualization: Apple's on a Mac, KVM on Linux. The app ships
//! its own copy (scripts/fetch-lima.sh) and keeps its machines apart from any
//! Lima the person uses themselves.
//!
//! Every call blocks until limactl finishes: run them off the main thread.

use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;

use super::{
    linux,
    machine::{Size, Vm},
};

/// What Lima reports about one machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    Running,
    Stopped,
    /// Lima can't use it (a damaged or half-made machine).
    Broken,
}

/// What `limactl list` says about the app's machines, by name: whether each
/// runs, and how big its settings make it. Lima's settings are the one record
/// of a machine's size, so the app never keeps a copy that could disagree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub machines: HashMap<String, Machine>,
    /// Missing for a machine whose settings Lima couldn't read.
    pub sizes: HashMap<String, Size>,
}

#[derive(Debug, Clone)]
pub struct Lima {
    limactl: PathBuf,
    /// LIMA_HOME: where the machines live. Kept short on purpose: each
    /// machine's control sockets live under it, and macOS refuses socket
    /// paths longer than 104 bytes, which an Application Support path
    /// plus a long user name can pass (Linux allows 108).
    home: PathBuf,
    vm: Vm,
}

impl Lima {
    pub fn new(limactl: PathBuf, home: PathBuf, vm: Vm) -> Self {
        Self { limactl, home, vm }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn vm(&self) -> Vm {
        self.vm
    }

    /// Why no workspace can be made here now, asked before one is. On Linux
    /// the computer may lack what running one needs, or the space for it.
    pub fn check_new(&self) -> Result<(), String> {
        match self.vm {
            Vm::Apple => Ok(()),
            Vm::Kvm => linux::check_new(&self.home),
        }
    }

    /// Never a machine without KVM: Lima would run it all in software, too
    /// slow for Möbius ever to answer.
    fn check_runs(&self) -> Result<(), String> {
        match self.vm {
            Vm::Apple => Ok(()),
            Vm::Kvm => linux::check_kvm(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let _ = std::fs::create_dir_all(&self.home);
        let mut command = Command::new(&self.limactl);
        command
            .args(args)
            .env("LIMA_HOME", &self.home)
            // Never the app's own folder: a refused `edit` saves its rejected
            // settings there (lima.REJECTED.yaml), which is `/` when the app is
            // opened from the Finder and the source folder under `tauri dev`.
            .current_dir(std::env::temp_dir())
            // With no terminal limactl never waits for an answer (create and
            // start are also told --tty=false).
            .stdin(Stdio::null());
        linux::leave_appimage(&mut command);
        command
    }

    fn run(&self, args: &[&str]) -> Result<String, String> {
        let output = self.command(args).output().map_err(|error| format!("Couldn't run Lima: {error}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(failure_message(&String::from_utf8_lossy(&output.stderr)))
        }
    }

    /// Like `run`, but gives up after `within`: limactl and everything it
    /// started (`limactl shell` runs ssh as its child) are killed and reaped,
    /// so a call into the machine that never returns can't hold up what follows.
    fn run_within(&self, args: &[&str], within: Duration) -> Result<String, String> {
        let mut command = self.command(args);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        // Its own process group, so a timeout reaches ssh too.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().map_err(|error| format!("Couldn't run Lima: {error}"))?;
        // Read on their own threads, so a full pipe can't stall the child.
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let deadline = Instant::now() + within;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(100)),
                Ok(None) => {
                    kill_group(&mut child);
                    return Err(format!("No answer within {} seconds.", within.as_secs()));
                }
                Err(error) => {
                    kill_group(&mut child);
                    return Err(format!("Couldn't follow Lima: {error}"));
                }
            }
        };
        if status.success() {
            Ok(stdout.join().unwrap_or_default())
        } else {
            Err(failure_message(&stderr.join().unwrap_or_default()))
        }
    }

    /// Makes the machine (downloads Debian the first time) without starting it.
    pub fn create(&self, name: &str, definition: &str) -> Result<(), String> {
        // Outside LIMA_HOME: Lima takes every entry there for a machine.
        let file = std::env::temp_dir().join(format!("mobius-{name}.yaml"));
        std::fs::write(&file, definition).map_err(|error| format!("Couldn't save the machine's settings: {error}"))?;
        let path = file.to_string_lossy().into_owned();
        let result = self.run(&["create", "--tty=false", "--name", name, &path]).map(|_| ());
        let _ = std::fs::remove_file(&file);
        result
    }

    /// Starts the machine and waits until its setup has run (Lima's own
    /// limit is ten minutes; the first start installs Docker).
    pub fn start(&self, name: &str) -> Result<(), String> {
        self.check_runs()?;
        self.run(&["start", "--tty=false", name]).map(|_| ())
    }

    /// Gives a stopped machine a new size, used from its next start. Lima
    /// refuses to change a running machine or shrink a disk; the disk grows on
    /// that start. With --tty=false it never starts the machine itself.
    pub fn resize(&self, name: &str, size: Size) -> Result<(), String> {
        let (cpus, memory, disk) = (size.cpus.to_string(), size.memory_gib.to_string(), size.disk_gib.to_string());
        self.run(&["edit", "--tty=false", "--cpus", &cpus, "--memory", &memory, "--disk", &disk, name])
            .map(|_| ())
            .map_err(|message| refusal_reason(&message).to_string())
    }

    /// Gives a stopped machine the current setup script, run from its next
    /// start (`machine::provision_edit`). Like Resize, Lima refuses a running one.
    pub fn reprovision(&self, name: &str, port: u16) -> Result<(), String> {
        let edit = super::machine::provision_edit(port, self.vm);
        self.run(&["edit", "--tty=false", "--set", &edit, name])
            .map(|_| ())
            .map_err(|message| refusal_reason(&message).to_string())
    }

    pub fn stop(&self, name: &str) -> Result<(), String> {
        self.run(&["stop", name]).map(|_| ())
    }

    /// Deletes the machine and its disk: the workspace's data goes with it.
    pub fn delete(&self, name: &str) -> Result<(), String> {
        self.run(&["delete", "--force", name]).map(|_| ())
    }

    /// Runs a command as root inside a running machine and returns what it
    /// printed, giving up after `within` (`run_within`).
    pub fn as_root_within(&self, name: &str, command: &[&str], within: Duration) -> Result<String, String> {
        // --workdir: this computer's current folder isn't shared with the machine.
        let mut args = vec!["shell", "--workdir", "/", name, "sudo"];
        args.extend_from_slice(command);
        self.run_within(&args, within)
    }

    /// Every machine of the app's, by name.
    pub fn machines(&self) -> Result<Listing, String> {
        self.run(&["list", "--json"]).and_then(|text| parse_list(&text))
    }

    /// Whether the machine exists, asked afresh: listed by Lima, or its folder
    /// is still there (Lima leaves out of its list a machine it can't read).
    /// An error when that can't be told.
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

/// Reads a child's pipe to its end on a thread of its own. The thread ends
/// when the last process holding the pipe does.
fn drain(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Kills a timed-out limactl with every process of its group, then reaps it.
fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    {
        // A negative id names the process group (`run_within` made one).
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// `limactl list --json` prints one JSON object per machine, one per line
/// (nothing when there are none). A line that isn't one makes the whole list
/// unreadable: a machine missing from it must really be gone.
pub fn parse_list(text: &str) -> Result<Listing, String> {
    #[derive(Deserialize)]
    struct Item {
        name: String,
        status: String,
        /// From the machine's settings; left out (or 0) when Lima couldn't read them.
        #[serde(default)]
        cpus: u32,
        /// Bytes.
        #[serde(default)]
        memory: u64,
        /// Bytes.
        #[serde(default)]
        disk: u64,
    }
    let mut listing = Listing::default();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let item =
            serde_json::from_str::<Item>(line).map_err(|_| "Lima's list of machines couldn't be read.".to_string())?;
        let machine = match item.status.as_str() {
            "Running" => Machine::Running,
            "Stopped" => Machine::Stopped,
            _ => Machine::Broken,
        };
        if item.cpus > 0 && item.memory > 0 && item.disk > 0 {
            // The app gives whole GiB; anything else is rounded up, so a disk
            // is never shown smaller than it is (Lima refuses to shrink one).
            let gib = |bytes: u64| u32::try_from(bytes.div_ceil(1 << 30)).unwrap_or(u32::MAX);
            let size = Size { cpus: item.cpus, memory_gib: gib(item.memory), disk_gib: gib(item.disk) };
            listing.sizes.insert(item.name.clone(), size);
        }
        listing.machines.insert(item.name, machine);
    }
    Ok(listing)
}

/// Why Lima refused new settings, without its note about the copy it saved
/// ("the YAML is invalid, saved the buffer as `lima.REJECTED.yaml`: <why>").
fn refusal_reason(message: &str) -> &str {
    const SAVED: &str = "lima.REJECTED.yaml`: ";
    message.find(SAVED).map_or(message, |at| &message[at + SAVED.len()..])
}

/// The reason in limactl's log (`level=fatal msg="…"`), or its last line.
pub fn failure_message(stderr: &str) -> String {
    let reason = stderr.lines().rev().find_map(|line| {
        if !(line.contains("level=fatal") || line.contains("level=error")) {
            return None;
        }
        let start = line.find("msg=\"")? + 5;
        let rest = &line[start..];
        let end = rest.rfind('"')?;
        Some(rest[..end].replace("\\\"", "\""))
    });
    reason
        .or_else(|| stderr.lines().rev().find(|line| !line.trim().is_empty()).map(str::to_string))
        .unwrap_or_else(|| "Lima stopped without saying why.".into())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Held by each test that writes a script and runs one: a script written
    /// while another test starts a process can't run ("Text file busy"), since
    /// the new process holds the file open until it execs.
    #[cfg(unix)]
    pub(crate) fn running_scripts() -> std::sync::MutexGuard<'static, ()> {
        static RUNNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        RUNNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A Lima whose limactl is the shell script `body`, in a folder of its own.
    #[cfg(unix)]
    pub(crate) fn stand_in(name: &str, body: &str) -> Lima {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mobius-lima-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let limactl = dir.join("limactl");
        std::fs::write(&limactl, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&limactl, std::fs::Permissions::from_mode(0o755)).unwrap();
        Lima::new(limactl, dir.join("home"), Vm::Apple)
    }

    #[cfg(unix)]
    #[test]
    fn a_call_into_the_machine_that_never_returns_is_given_up_on() {
        let _running = running_scripts();
        // As `limactl shell` does: ssh runs as limactl's child and holds its output.
        let lima = stand_in("hangs", "sleep 30 &\nwait");
        let began = Instant::now();
        let result = lima.as_root_within("m-1", &["docker", "stop", "mobius"], Duration::from_secs(1));
        assert_eq!(result, Err("No answer within 1 seconds.".to_string()));
        assert!(began.elapsed() < Duration::from_secs(5), "took {:?}", began.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn a_call_within_its_time_says_what_it_said() {
        let _running = running_scripts();
        let lima = stand_in("answers", "echo \"$@\"");
        let said = lima.as_root_within("m-1", &["docker", "stop", "mobius"], Duration::from_secs(10));
        assert_eq!(said.as_deref(), Ok("shell --workdir / m-1 sudo docker stop mobius\n"));
        let lima = stand_in("fails", "echo 'level=fatal msg=\"no such container\"' >&2\nexit 1");
        let failed = lima.as_root_within("m-1", &["docker", "start", "mobius"], Duration::from_secs(10));
        assert_eq!(failed, Err("no such container".to_string()));
    }

    #[test]
    fn the_machine_list_is_read_line_by_line() {
        let text = concat!(
            r#"{"name":"m-1a2b3c","status":"Running","dir":"/x"}"#,
            "\n",
            r#"{"name":"m-4d5e6f","status":"Stopped"}"#,
            "\n",
            r#"{"name":"m-000000","status":"Broken"}"#,
            "\n"
        );
        let list = parse_list(text).unwrap().machines;
        assert_eq!(list.len(), 3);
        assert_eq!(list["m-1a2b3c"], Machine::Running);
        assert_eq!(list["m-4d5e6f"], Machine::Stopped);
        assert_eq!(list["m-000000"], Machine::Broken);
        assert_eq!(parse_list("").unwrap(), Listing::default());
    }

    #[test]
    fn a_machines_size_is_read_from_limas_own_settings() {
        let text = concat!(
            // 6 GiB and 100 GiB, as Lima reports them: bytes.
            r#"{"name":"m-1","status":"Stopped","cpus":4,"memory":6442450944,"disk":107374182400}"#,
            "\n",
            // Settings Lima couldn't read: no size, rather than a made-up one.
            r#"{"name":"m-2","status":"Broken"}"#,
            "\n",
            // A disk of 64.5 GiB is offered as 65, never less than it is.
            r#"{"name":"m-3","status":"Running","cpus":2,"memory":4294967296,"disk":69256347648}"#,
            "\n"
        );
        let list = parse_list(text).unwrap();
        assert_eq!(list.sizes["m-1"], Size { cpus: 4, memory_gib: 6, disk_gib: 100 });
        assert!(!list.sizes.contains_key("m-2"));
        assert_eq!(list.machines["m-2"], Machine::Broken);
        assert_eq!(list.sizes["m-3"].disk_gib, 65);
    }

    #[test]
    fn a_list_that_cant_be_read_isnt_taken_for_no_machines() {
        assert!(parse_list("not json\n").is_err());
        assert!(parse_list(concat!(r#"{"name":"m-1a2b3c","status":"Running"}"#, "\n{\"name\":")).is_err());
        assert!(parse_list(r#"{"status":"Running"}"#).is_err());
    }

    /// A Lima whose limactl is a script printing `list` and exiting with `code`.
    #[cfg(unix)]
    fn fake_lima(name: &str, list: &str, code: i32) -> Lima {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mobius-lima-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let limactl = dir.join("limactl");
        std::fs::write(
            &limactl,
            format!("#!/bin/sh\nprintf '%s' '{list}'\necho 'level=fatal msg=\"no\"' >&2\nexit {code}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&limactl, std::fs::Permissions::from_mode(0o755)).unwrap();
        Lima::new(limactl, dir.join("home"), Vm::Apple)
    }

    #[cfg(unix)]
    #[test]
    fn a_machine_is_gone_only_when_lima_says_so_and_its_folder_is_gone() {
        let _running = running_scripts();
        let listed = fake_lima("listed", r#"{"name":"m-1","status":"Stopped"}"#, 0);
        assert_eq!(listed.has("m-1"), Ok(true));
        assert_eq!(listed.has("m-2"), Ok(false));

        // Left out of the list, but its folder is still there.
        std::fs::create_dir_all(listed.home.join("m-2")).unwrap();
        assert_eq!(listed.has("m-2"), Ok(true));

        // Lima didn't answer, or answered something unreadable: not "gone".
        let failed = fake_lima("failed", "", 1);
        let garbled = fake_lima("garbled", "oops", 0);
        assert!(failed.has("m-1").is_err());
        assert!(garbled.has("m-1").is_err());
        for lima in [listed, failed, garbled] {
            let _ = std::fs::remove_dir_all(lima.home.parent().unwrap());
        }
    }

    #[test]
    fn a_refused_size_says_only_why() {
        assert_eq!(
            refusal_reason(
                "the YAML is invalid, saved the buffer as `lima.REJECTED.yaml`: field `disk`: shrinking the disk (100GiB --> 64GiB) is not supported"
            ),
            "field `disk`: shrinking the disk (100GiB --> 64GiB) is not supported"
        );
        assert_eq!(refusal_reason("cannot edit a running instance"), "cannot edit a running instance");
    }

    #[cfg(unix)]
    #[test]
    fn lima_runs_in_a_scratch_folder_not_the_apps() {
        let _running = running_scripts();
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mobius-lima-test-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let limactl = dir.join("limactl");
        std::fs::write(&limactl, "#!/bin/sh\npwd\n").unwrap();
        std::fs::set_permissions(&limactl, std::fs::Permissions::from_mode(0o755)).unwrap();
        let lima = Lima::new(limactl, dir.join("home"), Vm::Apple);
        let folder = lima.run(&["edit"]).unwrap();
        assert_eq!(std::fs::canonicalize(folder.trim()).unwrap(), std::fs::canonicalize(std::env::temp_dir()).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_shows_limas_own_reason() {
        let stderr = concat!(
            "time=\"2026-12-11T10:00:00+01:00\" level=info msg=\"Starting the instance\"\n",
            "time=\"2026-12-11T10:00:01+01:00\" level=fatal msg=\"instance \\\"m-1\\\" already exists\"\n"
        );
        assert_eq!(failure_message(stderr), "instance \"m-1\" already exists");
        assert_eq!(failure_message("plain trouble\n\n"), "plain trouble");
        assert_eq!(failure_message(""), "Lima stopped without saying why.");
    }
}
