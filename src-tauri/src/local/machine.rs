//! The Linux machine one local workspace runs in: its size, its address on
//! this computer, and the Lima definition made from mobius-host.yaml.

use std::net::{Ipv4Addr, TcpListener};

use serde::{Deserialize, Serialize};

/// The Möbius image a new workspace starts from. Updates replace it later.
pub const MOBIUS_IMAGE: &str = "ghcr.io/mobius-os/mobius:main";
/// Official images are amd64-only for now; Rosetta runs them on Apple
/// silicon. Becomes linux/arm64 once an arm64 image is published.
pub const MOBIUS_IMAGE_PLATFORM: &str = "linux/amd64";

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

/// The Lima definition of a workspace's machine.
pub fn definition(size: Size, port: u16) -> String {
    include_str!("mobius-host.yaml")
        .replace("__CPUS__", &size.cpus.to_string())
        .replace("__MEMORY_GIB__", &size.memory_gib.to_string())
        .replace("__DISK_GIB__", &size.disk_gib.to_string())
        .replace("__PORT__", &port.to_string())
        .replace("__IMAGE_PLATFORM__", MOBIUS_IMAGE_PLATFORM)
        .replace("__IMAGE__", MOBIUS_IMAGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_definition_has_no_blank_left_to_fill() {
        let text = definition(Size::default_for(8), 41234);
        assert!(!text.contains("__"), "unfilled: {}", text.lines().find(|line| line.contains("__")).unwrap());
    }

    #[test]
    fn the_workspace_is_reachable_on_this_computers_loopback_only() {
        let text = definition(Size::default_for(8), 41234);
        assert!(text.contains("hostIP: \"127.0.0.1\""));
        assert!(text.contains("\"127.0.0.1:41234:8000\""));
        assert!(text.contains("FRONTEND_ORIGIN=http://127.0.0.1:41234"));
        // Every other port of the machine stays inside it.
        assert!(text.contains("guestPortRange: [1, 65535]\n  ignore: true"));
    }

    #[test]
    fn nothing_of_the_computer_is_shared_with_the_machine() {
        assert!(definition(Size::default_for(8), 41234).contains("\nmounts: []\n"));
    }

    #[test]
    fn the_machine_cant_reach_this_computers_loopback() {
        let text = definition(Size::default_for(8), 41234);
        assert!(text.contains("\nnetworkOpts:\n"));
        assert!(text.contains("\n  hostLoopback: false\n"));
        // Older Lima doesn't know the setting.
        assert!(text.contains("\nminimumLimaVersion: 2.3.0\n"));
    }

    #[test]
    fn the_secret_key_is_made_inside_the_machine_once() {
        let text = definition(Size::default_for(8), 41234);
        assert!(text.contains("if [ ! -s /etc/mobius/desktop.env ]"));
        assert!(text.contains("SECRET_KEY=$(openssl rand -hex 32)"));
    }

    #[test]
    fn the_secret_key_is_never_traced_into_the_boot_log() {
        let text = definition(Size::default_for(8), 41234);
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
    fn a_free_port_is_never_one_already_given() {
        let first = free_port(&[]).unwrap();
        assert_ne!(free_port(&[first]), Some(first));
    }
}
