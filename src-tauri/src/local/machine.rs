//! The Linux machine one local workspace runs in: its size, its address on
//! this computer, and the Lima definition made from mobius-host.yaml and how
//! this computer runs it (`Vm`).

use std::net::{Ipv4Addr, TcpListener};

use serde::{Deserialize, Serialize};

/// The Möbius image a new workspace starts from: the newest Stable release,
/// which a new workspace then follows. Updates replace it later.
pub const MOBIUS_IMAGE: &str = "ghcr.io/mobius-os/mobius:stable";
/// The reviewed Möbius commit whose desktop layout (deploy/desktop/compose.yml)
/// a workspace runs, and whose update helper it installs: mobius-os/mobius#2601
/// as merged. Official images are amd64-only for now: that layout asks for
/// them, and Rosetta runs them on Apple silicon.
pub const PLATFORM_REF: &str = "5576253858b6b05901cfafdf7891236d4c02988b";
/// Which setup script (provision.sh) a workspace's machine has. A machine with
/// an older one is given the current one on its next start, while it's stopped
/// (`Lima::reprovision`). Raise it whenever provision.sh changes in a way an
/// existing machine needs.
pub const SETUP: u32 = 2;

/// How Lima runs the machines on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vm {
    /// Apple silicon Macs: Apple's virtualization, with Rosetta for the image.
    Apple,
    /// 64-bit Intel and AMD Linux: QEMU with the kernel's KVM.
    Kvm,
}

/// How big the machine is. Memory is what it may use while running; the disk
/// grows as it fills, up to its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Size {
    pub cpus: u32,
    pub memory_gib: u32,
    pub disk_gib: u32,
}

impl Size {
    /// Möbius with a browser and coding agents is comfortable in 6 GiB, as on
    /// the smallest cloud plan; the machine never takes more than half the
    /// computer's processors.
    pub fn default_for(available_cpus: usize) -> Self {
        let cpus = (available_cpus / 2).clamp(2, 4) as u32;
        Size { cpus, memory_gib: 6, disk_gib: 64 }
    }

    /// The same size held within `bounds`, so a value the start screen sent can
    /// never ask for more than this computer can give (or less than Möbius
    /// needs). Each dimension is clamped on its own.
    pub fn clamped(self, bounds: &SizeBounds) -> Self {
        Size {
            cpus: self.cpus.clamp(bounds.min.cpus, bounds.max.cpus),
            memory_gib: self.memory_gib.clamp(bounds.min.memory_gib, bounds.max.memory_gib),
            disk_gib: self.disk_gib.clamp(bounds.min.disk_gib, bounds.max.disk_gib),
        }
    }

    /// A new size for a workspace that is `current` now, held within what
    /// Resize allows it (SizeBounds::for_resize).
    pub fn resized_from(self, current: Size, bounds: &SizeBounds) -> Self {
        self.clamped(&bounds.for_resize(current))
    }
}

/// How small and how large a local workspace may be on this computer, and the
/// size it starts proposing. The start screen (ui/launcher.js) shows these as
/// the limits and the preset of the "New workspace" form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeBounds {
    pub min: Size,
    pub max: Size,
    pub default: Size,
}

/// Smallest Möbius is comfortable in.
const MIN_CPUS: u32 = 2;
const MIN_MEMORY_GIB: u32 = 4;
/// Also the free space a new workspace needs on Windows, whose disks grow (wsl.rs).
pub const MIN_DISK_GIB: u32 = 16;
/// The disk only grows as it fills, up to its size, so a generous ceiling costs
/// nothing until it's used.
const MAX_DISK_GIB: u32 = 256;
/// Left for the computer itself, so a full-size machine never starves its system.
const MEMORY_HEADROOM_GIB: u32 = 4;

impl SizeBounds {
    /// The limits this computer allows and the size to propose, from how many
    /// processors and how much memory it has.
    pub fn for_host() -> Self {
        Self::from_host(host_cpus(), host_memory_gib())
    }

    /// Split out so it can be checked without a real computer.
    fn from_host(host_cpus: u32, host_memory_gib: u32) -> Self {
        let max_cpus = host_cpus.max(MIN_CPUS);
        let max_memory = host_memory_gib.saturating_sub(MEMORY_HEADROOM_GIB).max(MIN_MEMORY_GIB);
        let min = Size { cpus: MIN_CPUS, memory_gib: MIN_MEMORY_GIB, disk_gib: MIN_DISK_GIB };
        let max = Size { cpus: max_cpus, memory_gib: max_memory, disk_gib: MAX_DISK_GIB };
        let default = Size::default_for(host_cpus as usize).clamped(&SizeBounds { min, max, default: min });
        SizeBounds { min, max, default }
    }

    /// What Resize allows a workspace that is `current` now: this computer's
    /// limits, widened to take in what it already has, so keeping a value is
    /// always allowed; and never a smaller disk, since a disk grows but can't
    /// shrink. The start screen's Resize form shows the same limits
    /// (openResize in ui/launcher.js).
    pub fn for_resize(&self, current: Size) -> SizeBounds {
        let min = Size {
            cpus: self.min.cpus.min(current.cpus),
            memory_gib: self.min.memory_gib.min(current.memory_gib),
            disk_gib: current.disk_gib,
        };
        let max = Size {
            cpus: self.max.cpus.max(current.cpus),
            memory_gib: self.max.memory_gib.max(current.memory_gib),
            disk_gib: self.max.disk_gib.max(current.disk_gib),
        };
        SizeBounds { min, max, default: current }
    }
}

/// How many processors this computer has for a machine to use.
pub fn host_cpus() -> u32 {
    std::thread::available_parallelism().map_or(4, |n| usize::from(n) as u32).max(MIN_CPUS)
}

/// How much memory this computer has, in whole GiB. Falls back to 8 when it
/// can't be read, which only affects the limit the form offers.
pub fn host_memory_gib() -> u32 {
    host_memory_bytes().map_or(8, |bytes| (bytes / (1024 * 1024 * 1024)) as u32).max(MIN_MEMORY_GIB)
}

#[cfg(target_os = "macos")]
fn host_memory_bytes() -> Option<u64> {
    let output = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output().ok()?;
    std::str::from_utf8(&output.stdout).ok()?.trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn host_memory_bytes() -> Option<u64> {
    meminfo_total(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// Windows doesn't size machines (WSL).
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn host_memory_bytes() -> Option<u64> {
    None
}

/// The memory /proc/meminfo gives, in bytes ("MemTotal:  16316412 kB").
#[cfg(any(target_os = "linux", test))]
fn meminfo_total(text: &str) -> Option<u64> {
    let total = text.lines().find_map(|line| line.strip_prefix("MemTotal:"))?;
    total.trim().strip_suffix("kB")?.trim().parse::<u64>().ok().map(|kib| kib * 1024)
}

/// The workspace's address on this computer. Only this computer can reach it.
pub fn local_origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// A port nothing on this computer listens on now, and no other local
/// workspace was given. The machine takes it when it starts.
pub fn free_port(taken: &[u16]) -> Option<u16> {
    (0..20).find_map(|_| {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?.local_addr().ok()?.port();
        (!taken.contains(&port)).then_some(port)
    })
}

/// The Lima definition of a workspace's machine, as `vm` runs it.
pub fn definition(size: Size, port: u16, vm: Vm) -> String {
    include_str!("mobius-host.yaml")
        .replace(
            "__VM__",
            match vm {
                Vm::Apple => include_str!("vm-mac.yaml"),
                Vm::Kvm => include_str!("vm-linux.yaml"),
            }
            .trim_end(),
        )
        .replace("__CPUS__", &size.cpus.to_string())
        .replace("__MEMORY_GIB__", &size.memory_gib.to_string())
        .replace("__DISK_GIB__", &size.disk_gib.to_string())
        .replace("__PORT__", &port.to_string())
        .replace("__SETUP__\n", &indented(&setup_script(port, vm)))
}

/// A script as the lines of a YAML literal block, each four spaces in.
fn indented(script: &str) -> String {
    script.lines().map(|line| if line.is_empty() { "\n".to_string() } else { format!("    {line}\n") }).collect()
}

/// What a machine Lima runs goes through at every boot. On Linux it first
/// closes itself off from this computer (vm-linux.yaml says why), in the same
/// script, so that Docker and Möbius are never installed when that fails.
fn setup_script(port: u16, vm: Vm) -> String {
    let guard = match vm {
        Vm::Apple => "",
        Vm::Kvm => concat!(include_str!("computer-guard.sh"), "\n"),
    };
    format!("{guard}{}", provision_script(port))
}

/// The script that sets a workspace's machine up at every boot.
pub fn provision_script(port: u16) -> String {
    include_str!("provision.sh")
        .replace("__PORT__", &port.to_string())
        .replace("__PLATFORM_REF__", PLATFORM_REF)
        .replace("__IMAGE__", MOBIUS_IMAGE)
}

/// Lima's edit (`limactl edit --set`) that gives an existing machine the
/// current setup script. Lima turns off reading the environment in these
/// expressions, so the script goes in as one quoted string, where Lima keeps
/// everything but backslashes (it has none).
pub fn provision_edit(port: u16, vm: Vm) -> String {
    let script = serde_json::to_string(&setup_script(port, vm)).expect("a string always serializes");
    format!(r#".provision = [{{"mode": "system", "script": {script}}}]"#)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_definition_has_no_blank_left_to_fill() {
        for vm in [Vm::Apple, Vm::Kvm] {
            let text = definition(Size::default_for(8), 41234, vm);
            assert!(!text.contains("__"), "unfilled: {}", text.lines().find(|line| line.contains("__")).unwrap());
        }
    }

    #[test]
    fn the_workspace_is_reachable_on_this_computers_loopback_only() {
        // The same on Linux: only how the machine runs differs (`Vm`).
        let text = definition(Size::default_for(8), 41234, Vm::Kvm);
        assert!(text.contains("hostIP: \"127.0.0.1\""));
        // Möbius's desktop layout publishes it on the machine's loopback at
        // this port (pinned by its own test, test_rebuild_topology.py).
        assert!(text.contains("echo \"MOBIUS_PORT=41234\""));
        assert!(text.contains("LAYOUT=/opt/mobius/deploy/desktop/compose.yml"));
        assert!(text.contains("-f \"$LAYOUT\" up -d"));
        // Every other port of the machine stays inside it.
        assert!(text.contains("- guestIP: 0.0.0.0\n  guestIPMustBeZero: false\n  proto: any\n  ignore: true"));
    }

    #[test]
    fn the_setup_script_survives_limas_edit_unchanged() {
        // Lima's edit changes backslashes in the string it's given.
        assert!(!include_str!("provision.sh").contains('\\'));
        assert!(!include_str!("computer-guard.sh").contains('\\'));
        let edit = provision_edit(41234, Vm::Apple);
        assert!(edit.starts_with(r#".provision = [{"mode": "system", "script": ""#));
        assert!(!edit.contains("__"), "unfilled blank");
    }

    /// The script of a definition's one provision step, read back from its YAML.
    fn script_of(definition: &str) -> String {
        let steps = definition.split("\nprovision:\n").nth(1).expect("the provision step");
        let script = steps.strip_prefix("- mode: system\n  script: |\n").expect("a system script");
        script.lines().map(|line| format!("{}\n", line.strip_prefix("    ").unwrap_or(line))).collect()
    }

    #[test]
    fn a_new_machine_and_an_edited_one_get_the_same_script_as_their_only_step() {
        for vm in [Vm::Apple, Vm::Kvm] {
            let script = setup_script(41234, vm);
            assert_eq!(script_of(&definition(Size::default_for(8), 41234, vm)), script);
            let edit = provision_edit(41234, vm);
            let steps: serde_json::Value = serde_json::from_str(edit.strip_prefix(".provision = ").unwrap()).unwrap();
            assert_eq!(steps, serde_json::json!([{ "mode": "system", "script": script }]));
        }
    }

    #[test]
    fn a_mac_runs_it_with_apples_virtualization_and_linux_with_qemu() {
        let mac = definition(Size::default_for(8), 41234, Vm::Apple);
        assert!(mac.contains("\nvmType: vz\narch: aarch64\n") && mac.contains("rosetta:"));
        let linux = definition(Size::default_for(8), 41234, Vm::Kvm);
        assert!(linux.contains("\nvmType: qemu\narch: x86_64\n") && !linux.contains("rosetta:"));
        // Lima won't start a QEMU machine that has the Mac's setting.
        assert!(!linux.contains("\n  hostLoopback: false\n"));
    }

    #[test]
    fn on_linux_the_machine_closes_itself_off_from_this_computer_before_anything_else() {
        assert_eq!(setup_script(41234, Vm::Apple), provision_script(41234));
        // Every address QEMU hands to this computer's loopback, from the
        // machine's programs and from Möbius's container alike, but for name
        // lookups and answers to what this computer opened.
        let guard = include_str!("computer-guard.sh");
        for refused in ["ip daddr 192.168.5.0/24 counter reject", "ip6 daddr fec0::/10 counter reject"] {
            assert!(guard.find("ct state established,related accept").unwrap() < guard.find(refused).unwrap());
        }
        // The two addresses for everyone that reach it as well, before `guard`
        // lets broadcasts through; DHCP still works.
        let from_machine = guard.split("chain from_machine {").nth(1).unwrap().split("jump guard").next().unwrap();
        for dropped in
            ["ip daddr 255.255.255.255 udp dport != 67 counter drop", "ip6 daddr ff02::1 meta l4proto udp counter drop"]
        {
            assert!(from_machine.contains(dropped));
        }
        assert!(guard.contains("type filter hook output") && guard.contains("type filter hook prerouting"));
        // Docker, and so Möbius, never starts without it.
        assert!(
            guard.contains("RequiredBy=docker.service") && guard.contains("Before=network-pre.target docker.service")
        );
    }

    /// Runs the Linux setup script with stand-ins for the machine's programs, and
    /// gives whether it ended well and what it asked of apt-get. `nftables` is how
    /// the stand-in installs that; `nft` is the program this then leaves.
    #[cfg(unix)]
    fn set_up_with(name: &str, nftables: &str, nft: &str) -> (bool, Vec<String>) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mobius-guard-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("etc/systemd/system")).unwrap();
        let at = dir.to_str().unwrap();
        let program = |name: &str, does: &str| {
            std::fs::write(dir.join(name), format!("#!/bin/sh\n{does}\n")).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        program("nft-when-installed", nft);
        let installed = format!("PATH=/usr/bin:/bin; cp {at}/nft-when-installed {at}/nft");
        program(
            "apt-get",
            &format!(
                "echo \"$*\" >> {at}/asked\ncase \"$*\" in *nftables)\n{}\nesac",
                nftables.replace("INSTALLED", &installed).replace("DIR", at)
            ),
        );
        for name in ["cat", "systemctl", "sleep"] {
            program(name, "exit 0");
        }
        // Nothing of this computer: only the stand-ins are found (Docker's part
        // stops at the first program it lacks), and /etc is the folder's.
        let ended = std::process::Command::new("/bin/bash")
            .args(["-c", &setup_script(41234, Vm::Kvm).replace("/etc/", &format!("{at}/etc/"))])
            .env("PATH", &dir)
            .output()
            .unwrap();
        let asked = std::fs::read_to_string(dir.join("asked")).unwrap().lines().map(str::to_string).collect();
        let _ = std::fs::remove_dir_all(&dir);
        (ended.status.success(), asked)
    }

    #[cfg(unix)]
    #[test]
    fn docker_and_mobius_are_never_installed_without_the_guard() {
        const DOCKERS: &str = "install -y ca-certificates curl openssl";
        // nftables never installs: tried a few times, then nothing more.
        let (ended_well, asked) = set_up_with("missing", "exit 100", "exit 0");
        assert!(!ended_well);
        assert_eq!(asked, ["update", "install -y nftables"].repeat(5));
        // It installs, but the rules don't load.
        let (ended_well, asked) = set_up_with("refused", "INSTALLED", "exit 1");
        assert!(!ended_well);
        assert_eq!(asked, ["update", "install -y nftables"]);
        // It installs the second time, and the rules load: on to Docker.
        let second = "[ -e DIR/tried ] || { : > DIR/tried; exit 100; }\nINSTALLED";
        let (_, asked) = set_up_with("second", second, "exit 0");
        assert_eq!(asked.iter().filter(|asked| *asked == "install -y nftables").count(), 2);
        assert!(asked.contains(&DOCKERS.to_string()), "{asked:?}");
    }

    #[test]
    fn the_computers_memory_is_read_on_linux() {
        assert_eq!(meminfo_total("MemTotal:       16316412 kB\nMemFree: 1 kB\n"), Some(16_316_412 * 1024));
        assert_eq!(meminfo_total("MemFree: 1 kB\n"), None);
    }

    #[test]
    fn the_container_is_left_to_the_update_helper_once_it_is_installed() {
        let script = provision_script(41234);
        let start = &script[script.find("<<'START'").unwrap()..script.find("\nSTART\n").unwrap()];
        // With the helper installed, Compose never runs: only the container it left is started.
        let managed = start.find("config.v4.json").unwrap();
        let compose = start.find("docker compose").unwrap();
        assert!(managed < compose && start[managed..compose].contains("exec docker start mobius"));
        // An interrupted replacement is the helper's to finish.
        assert!(start[managed..compose].contains("transaction.json ] && exit 0"));
        // The checkout the helper was installed from is never swapped under it.
        let fetch = start.find("git -C /opt/mobius.new fetch").unwrap();
        assert!(start[managed..fetch].contains("exec docker start mobius"));
    }

    /// The part of the setup script between `from` and the next line `until`.
    fn section<'a>(script: &'a str, from: &str, until: &str) -> &'a str {
        let begin = script.find(from).unwrap();
        let end = begin + script[begin..].find(&format!("\n{until}\n")).unwrap();
        &script[begin..end]
    }

    #[test]
    fn a_failed_first_download_of_the_layout_is_tried_again() {
        let script = provision_script(41234);
        // The checkout is fetched by the start, which systemd tries again, and
        // never by the setup itself, whose failure Lima leaves behind.
        assert_eq!(script.matches("git -C /opt/mobius.new fetch").count(), 1);
        let start = section(&script, "<<'START'", "START");
        assert!(start.contains("git -C /opt/mobius.new fetch -q --depth 1"));
        // It's swapped in only once it's complete.
        assert!(start.find("checkout -q FETCH_HEAD").unwrap() < start.find("mv /opt/mobius.new /opt/mobius").unwrap());
        let unit = section(&script, "cat > /etc/systemd/system/mobius.service", "UNIT");
        assert!(unit.contains("ExecStart=/usr/local/sbin/mobius-desktop-start"));
        assert!(unit.contains("Restart=on-failure"));
    }

    #[test]
    fn a_workspace_running_the_old_layout_moves_to_mobiuss_on_that_boot() {
        let script = provision_script(41234);
        let layout = "/opt/mobius/deploy/desktop/compose.yml";
        // Whether this boot replaces the old unit is read from its file before
        // the new one is written, never from the old start's state, which may
        // still be activating or waiting to retry…
        let unit = "cat > /etc/systemd/system/mobius.service";
        let read = script.find("OLD_START=false").unwrap();
        assert!(read < script.find(unit).unwrap());
        let decide = section(&script, "OLD_START=false", "fi");
        assert!(decide.contains("! grep -q mobius-desktop-start /etc/systemd/system/mobius.service"));
        assert!(!script.contains("is-active"));
        // …and its start is restarted once the new unit is loaded, whatever it's doing.
        let reconcile = section(&script, "if [ \"$OLD_START\" = true ]; then", "fi");
        assert!(reconcile.contains("systemctl restart --no-block mobius.service"));
        assert!(script.find("systemctl daemon-reload").unwrap() < script.find("if [ \"$OLD_START\" = true ]").unwrap());
        // …and the start makes the container again from Möbius's layout.
        let start = section(&script, "<<'START'", "START");
        assert!(start.contains(&format!("LAYOUT={layout}")));
        assert!(start.contains("project.config_files\"}}' mobius)\" != \"$LAYOUT\" ]"));
        assert!(start.contains("up -d --pull missing $RECREATE"));
        // The data stays: its volume is outside every Compose project, and nothing removes it.
        for removal in ["down", "docker rm", "volume rm", "-v "] {
            assert!(!start.contains(removal), "{removal}");
        }
    }

    #[test]
    fn an_interrupted_helper_install_is_tried_again_until_it_is_certified() {
        let script = provision_script(41234);
        // The installer writes the helper's settings well before its last
        // step, certifying the helper: only that ends the retries.
        let unit = section(&script, "cat > /etc/systemd/system/mobius-update-helper.service", "UNIT");
        assert!(unit.contains("ConditionFileNotEmpty=!/var/lib/mobius-rebuild/helper-protocol"));
        assert!(!unit.contains("config.v4.json"));
        assert!(unit.contains("Restart=on-failure"));
        // The settings still hand the container to the helper.
        let start = section(&script, "<<'START'", "START");
        assert!(start.contains("if [ -e /etc/mobius-rebuild/config.v4.json ]; then"));
    }

    #[test]
    fn nothing_of_the_computer_is_shared_with_the_machine() {
        assert!(definition(Size::default_for(8), 41234, Vm::Apple).contains("\nmounts: []\n"));
    }

    #[test]
    fn the_machine_cant_reach_this_computers_loopback() {
        let text = definition(Size::default_for(8), 41234, Vm::Apple);
        assert!(text.contains("\nnetworkOpts:\n"));
        assert!(text.contains("\n  hostLoopback: false\n"));
        // Older Lima doesn't know the setting.
        assert!(text.contains("\nminimumLimaVersion: 2.3.0\n"));
    }

    #[test]
    fn the_secret_key_is_made_inside_the_machine_once() {
        let text = definition(Size::default_for(8), 41234, Vm::Apple);
        assert!(text.contains("if [ ! -s /etc/mobius/desktop.env ]"));
        assert!(text.contains("SECRET_KEY=$(openssl rand -hex 32)"));
    }

    #[test]
    fn the_secret_key_is_never_traced_into_the_boot_log() {
        let text = definition(Size::default_for(8), 41234, Vm::Apple);
        let made = text.find("SECRET_KEY=$(openssl").unwrap();
        let off = text[..made].rfind("set +x").expect("tracing is turned off before the key is made");
        // Nothing turns it back on in between.
        assert!(!text[off..made].contains("set -x") && !text[off..made].contains("set -eux"));
    }

    #[test]
    fn the_machine_takes_at_most_half_the_processors() {
        assert_eq!(Size::default_for(16).cpus, 4);
        assert_eq!(Size::default_for(6).cpus, 3);
        assert_eq!(Size::default_for(2).cpus, 2);
    }

    #[test]
    fn bounds_leave_room_for_the_computer_and_never_drop_below_the_minimum() {
        let roomy = SizeBounds::from_host(16, 32);
        assert_eq!(roomy.min, Size { cpus: 2, memory_gib: 4, disk_gib: 16 });
        assert_eq!(roomy.max.cpus, 16);
        assert_eq!(roomy.max.memory_gib, 28); // 32 GiB, less 4 for macOS.
        assert_eq!(roomy.max.disk_gib, 256);
        assert_eq!(roomy.default, Size { cpus: 4, memory_gib: 6, disk_gib: 64 });

        // A small computer still gets a usable, non-empty range.
        let small = SizeBounds::from_host(2, 8);
        assert_eq!(small.max.cpus, 2);
        assert_eq!(small.max.memory_gib, 4);
        assert!(small.min.memory_gib <= small.max.memory_gib);
        // The proposed default is held inside the range it offers.
        assert_eq!(small.default, small.default.clamped(&small));
    }

    #[test]
    fn a_chosen_size_is_held_inside_the_bounds() {
        let bounds = SizeBounds::from_host(8, 16);
        let too_big = Size { cpus: 64, memory_gib: 999, disk_gib: 9999 };
        assert_eq!(too_big.clamped(&bounds), bounds.max);
        let too_small = Size { cpus: 1, memory_gib: 1, disk_gib: 1 };
        assert_eq!(too_small.clamped(&bounds), bounds.min);
        let fine = Size { cpus: 6, memory_gib: 8, disk_gib: 100 };
        assert_eq!(fine.clamped(&bounds), fine);
    }

    #[test]
    fn a_resized_disk_never_shrinks() {
        let bounds = SizeBounds::from_host(8, 16);
        let current = Size { cpus: 4, memory_gib: 6, disk_gib: 100 };
        let smaller = Size { cpus: 2, memory_gib: 4, disk_gib: 32 };
        assert_eq!(smaller.resized_from(current, &bounds), Size { cpus: 2, memory_gib: 4, disk_gib: 100 });
        let larger = Size { cpus: 64, memory_gib: 999, disk_gib: 999 };
        assert_eq!(larger.resized_from(current, &bounds), Size { cpus: 8, memory_gib: 12, disk_gib: 256 });
    }

    #[test]
    fn resize_keeps_what_a_workspace_already_has_beyond_todays_limits() {
        // Made when the limits were wider (or changed outside the app).
        let bounds = SizeBounds::from_host(8, 16);
        let current = Size { cpus: 10, memory_gib: 14, disk_gib: 200 };
        // Only the disk changes: processors and memory stay as they are.
        let disk_only = Size { disk_gib: 250, ..current };
        assert_eq!(disk_only.resized_from(current, &bounds), disk_only);
        // They can go down, but not up past what it has.
        let more = Size { cpus: 12, memory_gib: 15, disk_gib: 200 };
        assert_eq!(more.resized_from(current, &bounds), current);
        let allowed = bounds.for_resize(current);
        assert_eq!(allowed.min, Size { cpus: 2, memory_gib: 4, disk_gib: 200 });
        assert_eq!(allowed.max, Size { cpus: 10, memory_gib: 14, disk_gib: 256 });
        // A disk already beyond today's limit is kept, not cut down.
        let huge = Size { disk_gib: 300, ..current };
        assert_eq!(huge.resized_from(huge, &bounds).disk_gib, 300);
        assert_eq!(allowed.default, current);
    }

    #[test]
    fn a_free_port_is_never_one_already_given() {
        let first = free_port(&[]).unwrap();
        assert_ne!(free_port(&[first]), Some(first));
    }
}
