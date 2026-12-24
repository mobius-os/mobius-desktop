//! What runs a workspace's Linux machine on this computer: Lima on a Mac and
//! on Linux (lima.rs), WSL on Windows (wsl.rs). The rest of local/ asks this
//! and never which one it is, except for what only one of them can do
//! (`sizes`, `one_running_at_a_time`).

use std::{path::Path, time::Duration};

use super::{
    lima::{Lima, Listing},
    machine::{self, Size},
    wsl::{Drive, Wsl},
};

#[derive(Debug, Clone)]
pub enum Engine {
    Lima(Lima),
    Wsl(Wsl),
}

impl Engine {
    /// Whether a workspace is given its own processors, memory and disk, and
    /// can be resized. WSL's are shared by all its distributions.
    pub fn sizes(&self) -> bool {
        matches!(self, Engine::Lima(_))
    }

    /// Whether only one workspace may run at a time: WSL's distributions share
    /// one network, where two Dockers would undo each other's rules.
    pub fn one_running_at_a_time(&self) -> bool {
        matches!(self, Engine::Wsl(_))
    }

    /// Why this computer can't take another workspace now, asked before one is
    /// made. WSL's own needs are its setup's and the chosen drive's.
    pub fn check_new(&self) -> Result<(), String> {
        match self {
            Engine::Lima(lima) => lima.check_new(),
            Engine::Wsl(_) => Ok(()),
        }
    }

    /// Makes the machine for a workspace on `port`, without starting it; on
    /// WSL in `base` (a chosen drive's, `drives`), on Lima always in its home.
    pub fn create(&self, name: &str, size: Size, port: u16, base: Option<&Path>) -> Result<(), String> {
        match self {
            Engine::Lima(lima) => lima.create(name, &machine::definition(size, port, lima.vm())),
            Engine::Wsl(wsl) => wsl.create(name, port, base),
        }
    }

    /// The drives a workspace may be put on, with their free space: WSL's
    /// disks grow wherever they are put. None on Lima, whose machines all
    /// live in its home.
    pub fn drives(&self) -> Option<Vec<Drive>> {
        match self {
            Engine::Lima(_) => None,
            Engine::Wsl(wsl) => Some(wsl.drives()),
        }
    }

    pub fn start(&self, name: &str) -> Result<(), String> {
        match self {
            Engine::Lima(lima) => lima.start(name),
            Engine::Wsl(wsl) => wsl.start(name),
        }
    }

    /// A machine other than `but` that may still start although it doesn't show
    /// as running (`Wsl::still_entering`). Lima never starts one for a command.
    pub fn still_entering(&self, but: Option<&str>) -> Result<Option<String>, String> {
        match self {
            Engine::Lima(_) => Ok(None),
            Engine::Wsl(wsl) => wsl.still_entering(but),
        }
    }

    /// Whether Stop stops Möbius inside the machine before the machine. Not on
    /// WSL, where a command in a machine that has already stopped starts it,
    /// and Docker with it: ending a distribution shuts it down (`Wsl::stop`).
    pub fn stops_mobius_first(&self) -> bool {
        matches!(self, Engine::Lima(_))
    }

    /// Whether a machine remembered with setup `setup` was never finished
    /// (`Wsl::finish`), so it can't start before it is. Lima's definition has
    /// everything from the start; there 0 is a machine made by an older version.
    pub fn unfinished(&self, setup: u32) -> bool {
        setup == 0 && matches!(self, Engine::Wsl(_))
    }

    /// Finishes a machine whose creation stopped after it was made.
    pub fn finish(&self, name: &str, port: u16) -> Result<(), String> {
        match self {
            Engine::Lima(_) => Ok(()),
            Engine::Wsl(wsl) => wsl.finish(name, port),
        }
    }

    /// Runs a running machine's setup again, where the start it runs from may
    /// have failed in it (WSL). Lima runs its own at boot only.
    pub fn set_up_again(&self, name: &str) -> Result<(), String> {
        match self {
            Engine::Lima(_) => Ok(()),
            Engine::Wsl(wsl) => wsl.set_up(name),
        }
    }

    pub fn stop(&self, name: &str) -> Result<(), String> {
        match self {
            Engine::Lima(lima) => lima.stop(name),
            Engine::Wsl(wsl) => wsl.stop(name),
        }
    }

    pub fn resize(&self, name: &str, size: Size) -> Result<(), String> {
        match self {
            Engine::Lima(lima) => lima.resize(name, size),
            Engine::Wsl(wsl) => wsl.resize(name),
        }
    }

    pub fn reprovision(&self, name: &str, port: u16) -> Result<(), String> {
        match self {
            Engine::Lima(lima) => lima.reprovision(name, port),
            Engine::Wsl(wsl) => wsl.reprovision(name, port),
        }
    }

    pub fn delete(&self, name: &str) -> Result<(), String> {
        match self {
            Engine::Lima(lima) => lima.delete(name),
            Engine::Wsl(wsl) => wsl.delete(name),
        }
    }

    pub fn as_root_within(&self, name: &str, command: &[&str], within: Duration) -> Result<String, String> {
        match self {
            Engine::Lima(lima) => lima.as_root_within(name, command, within),
            Engine::Wsl(wsl) => wsl.as_root_within(name, command, within),
        }
    }

    pub fn machines(&self) -> Result<Listing, String> {
        match self {
            Engine::Lima(lima) => lima.machines(),
            Engine::Wsl(wsl) => wsl.machines(),
        }
    }

    pub fn has(&self, name: &str) -> Result<bool, String> {
        match self {
            Engine::Lima(lima) => lima.has(name),
            Engine::Wsl(wsl) => wsl.has(name),
        }
    }
}
