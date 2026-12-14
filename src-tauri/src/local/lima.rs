//! The Lima command line (`limactl`), which runs the Linux machines with the
//! Mac's own virtualization. The app ships its own copy (scripts/fetch-lima.sh)
//! and keeps its machines apart from any Lima the person uses themselves.
//!
//! Every call blocks until limactl finishes: run them off the main thread.

use std::{
    collections::HashMap,
    path::PathBuf,
    process::{Command, Stdio},
};

use serde::Deserialize;

/// What Lima reports about one machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    Running,
    Stopped,
    /// Lima can't use it (a damaged or half-made machine).
    Broken,
}

#[derive(Debug, Clone)]
pub struct Lima {
    limactl: PathBuf,
    /// LIMA_HOME: where the machines live. Kept short on purpose: each
    /// machine's control sockets live under it, and macOS refuses socket
    /// paths longer than 104 bytes, which an Application Support path
    /// plus a long user name can pass.
    home: PathBuf,
}

impl Lima {
    pub fn new(limactl: PathBuf, home: PathBuf) -> Self {
        Self { limactl, home }
    }

    fn run(&self, args: &[&str]) -> Result<String, String> {
        let _ = std::fs::create_dir_all(&self.home);
        let output = Command::new(&self.limactl)
            .args(args)
            .env("LIMA_HOME", &self.home)
            // With no terminal limactl never waits for an answer (create and
            // start are also told --tty=false).
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("Couldn't run Lima: {error}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(failure_message(&String::from_utf8_lossy(&output.stderr)))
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
        self.run(&["start", "--tty=false", name]).map(|_| ())
    }

    /// Gives a stopped machine a new size, used from its next start. Lima
    /// refuses to change a running machine; its disk grows on that start.
    pub fn resize(&self, name: &str, cpus: u32, memory_gib: u32, disk_gib: u32) -> Result<(), String> {
        let (cpus, memory, disk) = (cpus.to_string(), memory_gib.to_string(), disk_gib.to_string());
        self.run(&["edit", "--tty=false", "--cpus", &cpus, "--memory", &memory, "--disk", &disk, name]).map(|_| ())
    }

    pub fn stop(&self, name: &str) -> Result<(), String> {
        self.run(&["stop", name]).map(|_| ())
    }

    /// Deletes the machine and its disk: the workspace's data goes with it.
    pub fn delete(&self, name: &str) -> Result<(), String> {
        self.run(&["delete", "--force", name]).map(|_| ())
    }

    /// Runs a command as root inside a running machine and returns what it printed.
    pub fn as_root(&self, name: &str, command: &[&str]) -> Result<String, String> {
        // --workdir: the Mac's current folder isn't shared with the machine.
        let mut args = vec!["shell", "--workdir", "/", name, "sudo"];
        args.extend_from_slice(command);
        self.run(&args)
    }

    /// Every machine of the app's, by name.
    pub fn machines(&self) -> Result<HashMap<String, Machine>, String> {
        self.run(&["list", "--json"]).and_then(|text| parse_list(&text))
    }

    /// Whether the machine exists, asked afresh: listed by Lima, or its folder
    /// is still there (Lima leaves out of its list a machine it can't read).
    /// An error when that can't be told.
    pub fn has(&self, name: &str) -> Result<bool, String> {
        if self.machines()?.contains_key(name) {
            return Ok(true);
        }
        match std::fs::symlink_metadata(self.home.join(name)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("Couldn't look for the machine's folder: {error}")),
        }
    }
}

/// `limactl list --json` prints one JSON object per machine, one per line
/// (nothing when there are none). A line that isn't one makes the whole list
/// unreadable: a machine missing from it must really be gone.
pub fn parse_list(text: &str) -> Result<HashMap<String, Machine>, String> {
    #[derive(Deserialize)]
    struct Item {
        name: String,
        status: String,
    }
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let item = serde_json::from_str::<Item>(line)
                .map_err(|_| "Lima's list of machines couldn't be read.".to_string())?;
            let machine = match item.status.as_str() {
                "Running" => Machine::Running,
                "Stopped" => Machine::Stopped,
                _ => Machine::Broken,
            };
            Ok((item.name, machine))
        })
        .collect()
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
mod tests {
    use super::*;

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
        let list = parse_list(text).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list["m-1a2b3c"], Machine::Running);
        assert_eq!(list["m-4d5e6f"], Machine::Stopped);
        assert_eq!(list["m-000000"], Machine::Broken);
        assert_eq!(parse_list("").unwrap().len(), 0);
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
        Lima::new(limactl, dir.join("home"))
    }

    #[cfg(unix)]
    #[test]
    fn a_machine_is_gone_only_when_lima_says_so_and_its_folder_is_gone() {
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
