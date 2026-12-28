//! Workspaces hosted on this computer.
//!
//! Each one is Möbius running in its own Linux machine (machine.rs): on a Mac
//! and on Linux a virtual machine Lima runs with the computer's own
//! virtualization (lima.rs, mobius-host.yaml; linux.rs for what Linux needs
//! first), on Windows a WSL distribution, which isn't as separate
//! from the computer (wsl.rs); engine.rs picks. The app
//! remembers which workspaces are its own (`localWorkspaces` in
//! settings.json); the engine knows whether each machine is running. Machines
//! keep running when the app quits, like a cloud workspace.
//!
//! For now a local workspace is reachable on this computer only, at
//! http://127.0.0.1:<port>, and signs people in itself. Möbius creates its
//! owner only with the one-time setup code it saves in its data folder, so
//! until then the start screen shows that code (`Setup`), and a workspace
//! opens by itself only once Möbius says it has its owner. Reaching it from
//! a phone comes with its mobius.you address.

pub mod engine;
pub mod lima;
pub mod linux;
pub mod machine;
pub mod setup;
pub mod wsl;

use std::{
    collections::HashMap,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::app::{self, desktop};
use engine::Engine;
use lima::{Listing, Machine};
use machine::{Size, Vm};

const REGISTRY: &str = "localWorkspaces";
/// The first start downloads Möbius, which can take long on a slow connection.
const FIRST_READY_WITHIN: Duration = Duration::from_secs(60 * 60);
const READY_WITHIN: Duration = Duration::from_secs(10 * 60);
/// How long a Docker call inside the machine may take (`docker stop` gives
/// Möbius 10 s to shut down, and reaching the machine takes a few more).
const GUEST_CALL_WITHIN: Duration = Duration::from_secs(30);
/// How long opening a workspace waits for its sign-in pass before it opens
/// and asks to sign in instead.
const SIGN_IN_PASS_WITHIN: Duration = Duration::from_secs(10);

/// How long a start waits for WSL to be done with another workspace.
const SETTLES_WITHIN: Duration = Duration::from_secs(5);
const NAME_MAX: usize = 60;
/// Under a running workspace whose machine still has an older setup script.
const SETUP_PENDING: &str = "Stop and start it once to turn on Möbius updates.";

/// A workspace this computer hosts, as remembered between launches. Its size
/// isn't kept here: Lima's settings for its machine are the one record of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalWorkspace {
    pub id: String,
    pub name: String,
    /// Lima's name for its machine.
    pub machine: String,
    pub port: u16,
    /// Which setup script its machine has (`machine::SETUP`); 0 for one made
    /// before the app kept count, or whose creation didn't get that far, which
    /// the next start brings up to date or finishes.
    #[serde(default)]
    pub setup: u32,
}

impl LocalWorkspace {
    pub fn url(&self) -> String {
        format!("{}/", machine::local_origin(self.port))
    }
}

/// What the start screen shows for one (ui/launcher.js).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalView {
    pub id: String,
    pub name: String,
    pub url: String,
    /// "creating" | "starting" | "running" | "resizing" | "stopping" | "stopped" | "deleting" | "failed"
    pub status: &'static str,
    pub detail: Option<String>,
    /// The one-time code Möbius asks for to create the workspace's owner,
    /// while it has none.
    pub setup_code: Option<String>,
    /// Whether it couldn't be told if the workspace has its owner yet, or its
    /// setup code couldn't be read: the start screen offers to check again.
    pub setup_unknown: bool,
    /// Its processors, memory and disk as Lima's settings give them, which
    /// Resize starts from; None while Lima hasn't said (Resize isn't offered).
    pub size: Option<Size>,
    /// Whether Lima last said its machine runs, whatever `status` shows (a
    /// start whose Möbius didn't answer is "failed" on a running machine):
    /// Resize says from this whether saving restarts it.
    pub running: bool,
    /// Where a start or creation is, for the start screen's progress bar.
    pub steps: Option<Steps>,
}

/// The steps of a start or a creation, and which one is under way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Steps {
    pub at: usize,
    pub names: &'static [&'static str],
}

/// What starting a workspace goes through (`start`). The machine may already run.
const START_STEPS: &[&str] = &["Starting the machine", "Starting Möbius"];
/// What stopping one goes through (`stop`).
const STOP_STEPS: &[&str] = &["Stopping Möbius", "Stopping the machine"];
/// What creating one goes through (`create`).
const CREATE_STEPS: &[&str] = &[
    "Preparing a Linux machine",
    "Starting it and installing Docker",
    "Downloading Möbius, which takes several minutes",
    "Getting Möbius ready",
];

/// What Resize was saved with (ui/launcher.js).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct ResizeRequest {
    /// The size chosen.
    pub size: Size,
    /// The size the form opened at: the change is made only while it still is,
    /// so a value nobody touched never undoes a newer one.
    pub from: Size,
    /// Whether the form said "Save and restart": a running workspace is
    /// stopped and started again only then.
    pub restart: bool,
}

/// How a Resize goes, decided from what Lima said within it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ResizePlan {
    /// Nothing to change: the workspace and its row stay as they were.
    Keep,
    /// Not changed, and why (said under its name).
    Refuse(String),
    /// Changed to `size`, stopped first and started again if `running`.
    Change { size: Size, running: bool },
}

/// Decides a Resize from `listing`, Lima's list read within it (None when that
/// read failed: an older look is never taken for the present size).
fn plan_resize(
    listing: Option<&Listing>,
    machine: &str,
    ask: &ResizeRequest,
    bounds: &machine::SizeBounds,
) -> ResizePlan {
    let Some((listing, current)) = listing.and_then(|listing| Some((listing, *listing.sizes.get(machine)?))) else {
        return ResizePlan::Refuse("Its size wasn't changed: Lima didn't say how big it is now.".into());
    };
    if current != ask.from {
        return ResizePlan::Refuse(
            "Its size wasn't changed: it changed after Resize was opened. Open Resize again to start from its present size."
                .into(),
        );
    }
    let size = ask.size.resized_from(current, bounds);
    if size == current {
        return ResizePlan::Keep;
    }
    let running = listing.machines.get(machine) == Some(&Machine::Running);
    if running && !ask.restart {
        return ResizePlan::Refuse(
            "Its size wasn't changed: it's running now, so saving would restart it. Open Resize again to save and restart."
                .into(),
        );
    }
    ResizePlan::Change { size, running }
}

/// What the app knows of a running workspace's owner.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Setup {
    /// Möbius said it has its owner. It keeps one, so this stays.
    Done,
    /// Möbius waits for its owner, who needs this one-time code.
    Code(String),
    /// Möbius didn't answer, or its code couldn't be read.
    Unknown,
}

impl Setup {
    /// Whether asking again needs the setup code read: Möbius waits for its
    /// owner and the code isn't known yet.
    fn needs_code(before: Option<&Setup>, answer: Option<bool>) -> bool {
        answer == Some(true) && !matches!(before, Some(Setup::Done | Setup::Code(_)))
    }

    /// What is known after asking Möbius again: `answer` is whether it waits
    /// for its owner (None: no answer), `code` the setup code if it was read.
    fn next(before: Option<&Setup>, answer: Option<bool>, code: Option<String>) -> Setup {
        match (before, answer) {
            (Some(Setup::Done), _) | (_, Some(false)) => Setup::Done,
            (Some(Setup::Code(code)), _) => Setup::Code(code.clone()),
            (_, Some(true)) => code.map_or(Setup::Unknown, Setup::Code),
            (_, None) => Setup::Unknown,
        }
    }
}

/// Something under way for one workspace, or how its last attempt ended when
/// that has to be said. Kept until the next attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Busy {
        status: &'static str,
        detail: String,
        steps: Option<Steps>,
    },
    Failed(String),
    /// A failure kept from an earlier attempt (`failure`, a start whose Möbius
    /// didn't answer, say), and why a later one changed nothing (`notice`):
    /// both are said, and Start still retries.
    FailedThen {
        failure: String,
        notice: String,
    },
    /// It ended with the workspace as it was, but not as asked (a size Lima
    /// refused): said under its name while its status follows Lima.
    Notice(String),
}

pub struct Hosting {
    /// None where the app can't host workspaces (see `Hosting::new`).
    engine: Option<Engine>,
    /// Windows: setting WSL up from the start screen, and checking it works.
    wsl_setup: Option<setup::Setup>,
    /// Linux: checking the computer has what Lima needs, and adding it.
    linux_setup: Option<linux::Setup>,
    phases: Mutex<HashMap<String, Phase>>,
    machines: Mutex<Inventory>,
    /// What is known of each running workspace's owner, by workspace id.
    setup: Mutex<HashMap<String, Setup>>,
    /// Why the last New workspace couldn't begin, until the next one.
    create_failed: Mutex<Option<String>>,
    /// How many times Stop or Delete began for each workspace: an open
    /// promised before then (an OpenTicket) is cancelled. Only ever held for
    /// a moment, on any thread.
    stops: Mutex<HashMap<String, u64>>,
    /// Held while an open puts a local workspace's view in place, and by Stop
    /// and Delete to cancel opens. Never taken on the main thread, which
    /// installs the view while it is held.
    installing: Mutex<()>,
    /// One per workspace, held shared by each read inside its machine nobody
    /// pressed Start for (`read_inside`): Stop and Delete wait for those.
    reading: Mutex<HashMap<String, Arc<RwLock<()>>>>,
    /// Which workspace is on its way to running, where only one may run at a
    /// time (WSL). Held through a StartSlot.
    starting: Mutex<Option<Starting>>,
    /// Where only one may run at a time (WSL), held shared by each read inside
    /// a machine for as long as it takes (`read_inside`), as it would start one
    /// that has just stopped, and by a start from taking its slot until it
    /// knows what runs (`ask_to_start`).
    entering: tauri::async_runtime::RwLock<()>,
}

/// The workspace a StartSlot is held for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Starting {
    /// None while a new workspace hasn't been given one yet.
    id: Option<String>,
    name: String,
}

/// The one start under way where only one workspace may run at a time: taken
/// before looking at what runs, and kept until the machine shows as running or
/// its failure has been looked into, so two starts never both find none.
struct StartSlot<'a>(&'a Hosting);

impl StartSlot<'_> {
    /// A new workspace got its id.
    fn is_for(&self, id: &str) {
        if let Some(starting) = self.0.starting().as_mut() {
            starting.id = Some(id.to_string());
        }
    }
}

impl Drop for StartSlot<'_> {
    fn drop(&mut self) {
        *self.0.starting() = None;
    }
}

/// Whether a workspace's machine may start now.
enum Admission<'a> {
    /// It may; the slot, where only one runs at a time, is kept until it has.
    Go(Option<StartSlot<'a>>),
    /// It may not, and why.
    No(String),
    /// The same workspace is already being started (a second press).
    Already,
}

/// What a Start finds, which says what it has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartFrom {
    /// The machine runs: only Möbius in it may have to be started.
    Running,
    Stopped,
    /// Its creation was interrupted: it's finished and started anew, whether
    /// it runs or not.
    Unfinished,
}

/// What Lima said about the machines, kept in order: a look at Lima that began
/// before a newer look, or before the app's own Start or Stop, never replaces
/// what that newer one said (looks can fail or finish out of order).
#[derive(Debug, Default)]
struct Inventory {
    machines: HashMap<String, Machine>,
    /// Each machine's size, as its settings gave it at the last look kept.
    sizes: HashMap<String, Size>,
    /// The last number given to a look or a change of the app's own.
    issued: u64,
    /// The number of what `machines` and `sizes` hold.
    kept: u64,
}

impl Inventory {
    /// A number for a look at Lima about to begin.
    fn look(&mut self) -> u64 {
        self.issued += 1;
        self.issued
    }

    /// Lima's list from look `number`, unless something newer is already kept.
    fn keep_list(&mut self, number: u64, listing: Listing) -> bool {
        if number <= self.kept {
            return false;
        }
        self.machines = listing.machines;
        self.sizes = listing.sizes;
        self.kept = number;
        true
    }

    /// What the app itself just did to a machine (it started or stopped):
    /// newer than any look already under way.
    fn keep_change(&mut self, name: &str, machine: Machine) {
        self.issued += 1;
        self.kept = self.issued;
        self.machines.insert(name.to_string(), machine);
    }

    /// The size the app itself just gave a machine, or None when an edit
    /// failed and its size isn't known until Lima is asked again: newer than
    /// any look already under way, so none of them brings back the old size.
    fn keep_size(&mut self, name: &str, size: Option<Size>) {
        self.issued += 1;
        self.kept = self.issued;
        match size {
            Some(size) => self.sizes.insert(name.to_string(), size),
            None => self.sizes.remove(name),
        };
    }

    fn get(&self, name: &str) -> Option<Machine> {
        self.machines.get(name).copied()
    }

    #[cfg(test)]
    fn size(&self, name: &str) -> Option<Size> {
        self.sizes.get(name).copied()
    }
}

/// An open promised by Start, Create or a click, good until Stop or Delete
/// begins for the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTicket {
    id: String,
    stops: u64,
}

impl Hosting {
    /// Lima on a Mac and on Linux, where the start screen's card adds what the
    /// computer lacks (`spawn_check_linux`); on Windows WSL once its program
    /// answers, with the setup wizard checking the rest in the background
    /// (`spawn_check_wsl`).
    pub fn new(app: &AppHandle) -> Self {
        let wsl = if cfg!(all(windows, target_arch = "x86_64")) { windows_wsl(app) } else { None };
        let engine = match &wsl {
            Some(wsl) => wsl.installed().then(|| Engine::Wsl(wsl.clone())),
            None => hosting_lima(app).map(Engine::Lima),
        };
        let linux_setup = match &engine {
            Some(Engine::Lima(lima)) if lima.vm() == Vm::Kvm => Some(linux::Setup::new(lima.home().to_path_buf())),
            _ => None,
        };
        Self { wsl_setup: wsl.map(setup::Setup::new), linux_setup, ..Self::with(engine) }
    }

    fn with(engine: Option<Engine>) -> Self {
        Self {
            engine,
            wsl_setup: None,
            linux_setup: None,
            phases: Mutex::default(),
            machines: Mutex::default(),
            setup: Mutex::default(),
            create_failed: Mutex::default(),
            stops: Mutex::default(),
            installing: Mutex::default(),
            reading: Mutex::default(),
            starting: Mutex::default(),
            entering: tauri::async_runtime::RwLock::default(),
        }
    }

    pub fn available(&self) -> bool {
        self.engine.is_some()
    }

    /// Whether workspaces here are given a size, and can be resized (not on WSL).
    pub fn sizes(&self) -> bool {
        self.engine.as_ref().is_some_and(Engine::sizes)
    }

    fn phases(&self) -> std::sync::MutexGuard<'_, HashMap<String, Phase>> {
        self.phases.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn machines(&self) -> std::sync::MutexGuard<'_, Inventory> {
        self.machines.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn setup(&self) -> std::sync::MutexGuard<'_, HashMap<String, Setup>> {
        self.setup.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn create_failed(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.create_failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stops(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.stops.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn ticket(&self, id: &str) -> OpenTicket {
        OpenTicket { id: id.to_string(), stops: self.stops().get(id).copied().unwrap_or(0) }
    }

    fn installing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.installing.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Cancels every open promised so far. Waits while one is putting its
    /// view in place, so the caller's close afterwards finds it.
    fn cancel_opens(&self, id: &str) {
        let _installing = self.installing();
        *self.stops().entry(id.to_string()).or_default() += 1;
    }

    /// Keeps Stop and Delete from cancelling while the workspace's view is put
    /// in place; None when they already did after the ticket was given.
    pub fn hold(&self, ticket: &OpenTicket) -> Option<std::sync::MutexGuard<'_, ()>> {
        let installing = self.installing();
        let stops = self.stops().get(&ticket.id).copied().unwrap_or(0);
        (stops == ticket.stops).then_some(installing)
    }

    fn starting(&self) -> std::sync::MutexGuard<'_, Option<Starting>> {
        self.starting.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn one_running_at_a_time(&self) -> bool {
        self.engine.as_ref().is_some_and(Engine::one_running_at_a_time)
    }

    /// Takes the one start there may be at a time (None where several may
    /// run), or says which workspace has it. Before looking at what runs.
    fn take_slot(&self, id: Option<&str>, name: &str) -> Result<Option<StartSlot<'_>>, Starting> {
        if !self.one_running_at_a_time() {
            return Ok(None);
        }
        let mut starting = self.starting();
        if let Some(other) = starting.as_ref() {
            return Err(other.clone());
        }
        *starting = Some(Starting { id: id.map(str::to_string), name: name.to_string() });
        Ok(Some(StartSlot(self)))
    }

    /// Asks whether the machine of workspace `id` (None: a new one) may start:
    /// takes the slot first, then `look`s at what runs. Where only one runs at
    /// a time, it waits for the reads already inside a machine and holds back
    /// the next ones until it knows, so none of them starts a machine it saw
    /// stopped: those it held back are refused by what it saw (`read_inside`).
    /// One the app gave up on may still start its machine, so while WSL isn't
    /// done with it that's a No too. Asked before looking: once WSL is done,
    /// what it started shows.
    async fn ask_to_start(
        &self,
        id: Option<&str>,
        name: &str,
        look: impl Future<Output = Result<(), String>>,
        workspaces: impl FnOnce() -> Vec<LocalWorkspace>,
    ) -> Admission<'_> {
        let _entering = if self.one_running_at_a_time() { Some(self.entering.write().await) } else { None };
        let slot = self.take_slot(id, name);
        let workspaces = workspaces();
        let entering = if matches!(slot, Ok(Some(_))) { self.still_entering(id, &workspaces).await } else { Ok(None) };
        let looked = look.await.and(entering);
        let entering = looked.clone().ok().flatten();
        match (self.admit_start(id, slot, looked.map(drop), &workspaces), entering) {
            (Admission::Go(_), Some(machine)) => {
                let name = workspaces.iter().find(|item| item.machine == machine).map(|item| item.name.as_str());
                Admission::No(format!(
                    "WSL hasn't finished with “{}” yet and may still start it. Try again in a moment; if this stays, restart Windows.",
                    name.unwrap_or("a deleted workspace")
                ))
            }
            (admission, _) => admission,
        }
    }

    /// The machine of another workspace than `id` that WSL may still start
    /// (`Engine::still_entering`), after a moment for it to be done, as right
    /// after a Stop. One last seen running isn't waited for: it's likely what
    /// has to be stopped first.
    async fn still_entering(&self, id: Option<&str>, workspaces: &[LocalWorkspace]) -> Result<Option<String>, String> {
        let own = workspaces.iter().find(|item| Some(item.id.as_str()) == id).map(|item| item.machine.as_str());
        let deadline = std::time::Instant::now() + SETTLES_WITHIN;
        loop {
            let entering = self.engine.as_ref().map_or(Ok(None), |engine| engine.still_entering(own))?;
            let Some(machine) = entering else { return Ok(None) };
            if self.machines().get(&machine) == Some(Machine::Running) || std::time::Instant::now() >= deadline {
                return Ok(Some(machine));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Whether workspace `id` (None: a new one) may start, from the slot it
    /// asked for and the look at the machines that followed. Where only one
    /// runs at a time, not knowing what runs is a No.
    fn admit_start<'a>(
        &self,
        id: Option<&str>,
        slot: Result<Option<StartSlot<'a>>, Starting>,
        looked: Result<(), String>,
        workspaces: &[LocalWorkspace],
    ) -> Admission<'a> {
        const ONE: &str = "on Windows, one workspace on this computer runs at a time.";
        let slot = match slot {
            Ok(None) => return Admission::Go(None),
            Ok(slot) => slot,
            Err(other) if id.is_some() && other.id.as_deref() == id => return Admission::Already,
            Err(other) => return Admission::No(format!("“{}” is still starting: {ONE}", other.name)),
        };
        if let Err(reason) = looked {
            return Admission::No(format!("It isn't clear whether another workspace is running. {reason}"));
        }
        let machines = self.machines();
        let running = workspaces
            .iter()
            .find(|item| Some(item.id.as_str()) != id && machines.get(&item.machine) == Some(Machine::Running));
        match running {
            Some(running) => Admission::No(format!("Stop “{}” first: {ONE}", running.name)),
            None => Admission::Go(slot),
        }
    }

    /// What an admitted Start of `item` finds, with its slot; None when it's
    /// already under way, and why when it wasn't admitted. That holds for a
    /// workspace last seen running too: it may have stopped since, and on WSL
    /// any command in a stopped machine starts it.
    fn start_from<'a>(
        &self,
        item: &LocalWorkspace,
        admission: Admission<'a>,
    ) -> Result<Option<(StartFrom, Option<StartSlot<'a>>)>, String> {
        let slot = match admission {
            Admission::Go(slot) => slot,
            Admission::No(reason) => return Err(reason),
            Admission::Already => return Ok(None),
        };
        let from = if self.engine.as_ref().is_some_and(|engine| engine.unfinished(item.setup)) {
            StartFrom::Unfinished
        } else if self.machines().get(&item.machine) == Some(Machine::Running) {
            StartFrom::Running
        } else {
            StartFrom::Stopped
        };
        Ok(Some((from, slot)))
    }

    fn reading(&self, id: &str) -> Arc<RwLock<()>> {
        self.reading.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(id.to_string()).or_default().clone()
    }

    /// Runs `read` inside the workspace's machine only while it runs and isn't
    /// being stopped or deleted, asked as `read` begins: on WSL any command in
    /// a stopped machine starts it again, and Möbius with it. The machine may
    /// still stop before `read` gets there, so no other workspace is let
    /// start until it's done, nor is it run once one was. None when it wasn't
    /// run. Blocks for as long as `read` does.
    fn read_inside<T>(&self, id: &str, machine: &str, read: impl FnOnce() -> T) -> Option<T> {
        let _entering = self.one_running_at_a_time().then(|| self.entering.blocking_read());
        if self.starting().as_ref().is_some_and(|starting| starting.id.as_deref() != Some(id)) {
            return None;
        }
        let reading = self.reading(id);
        let _reading = reading.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        let going = matches!(self.phases().get(id), Some(Phase::Busy { status: "stopping" | "deleting", .. }));
        let running = self.machines().get(machine) == Some(Machine::Running);
        (running && !going).then(read)
    }

    /// Waits for the reads already inside the workspace's machine. Called once
    /// the workspace is marked as stopping or deleting, so no other begins.
    fn wait_for_reads(&self, id: &str) {
        drop(self.reading(id).write().unwrap_or_else(|poisoned| poisoned.into_inner()));
    }

    /// Records what one check learned, against what is known now rather than
    /// when the check began: checks overlap (refresh, Check again, Start), and
    /// one that waited on reading the code mustn't undo a newer answer.
    /// Nothing is kept for a workspace that no longer `exists` (Delete removes
    /// its entry after forgetting it, so asking under the lock leaves none).
    fn settle_setup(&self, id: &str, answer: Option<bool>, code: Option<String>, exists: impl FnOnce() -> bool) {
        let mut setup = self.setup();
        if !exists() {
            return;
        }
        let now = Setup::next(setup.get(id), answer, code);
        setup.insert(id.to_string(), now);
    }

    /// Whether `id` may open by itself once Möbius answers: only once Möbius
    /// said it has its owner. Otherwise the start screen shows its setup code,
    /// which has to be seen first, or offers to check again.
    fn opens_when_ready(&self, id: &str) -> bool {
        self.setup().get(id) == Some(&Setup::Done)
    }

    /// How a click on Open may go now: None while something is under way for
    /// the workspace (a Stop, say: the start screen may not show it yet),
    /// otherwise whether its machine is running, as last kept.
    fn admit_open(&self, id: &str, machine: &str) -> Option<bool> {
        if matches!(self.phases().get(id), Some(Phase::Busy { .. })) {
            return None;
        }
        Some(self.machines().get(machine) == Some(Machine::Running))
    }

    /// Marks `id` busy unless something is already under way for it.
    fn begin(&self, id: &str, status: &'static str, detail: &str) -> bool {
        self.begin_from(id, status, detail).is_some()
    }

    /// Like `begin`, also giving back how the last attempt ended (None when
    /// nothing was kept), so one that changes nothing can leave it in place
    /// (`end_unchanged`). None when something is already under way.
    fn begin_from(&self, id: &str, status: &'static str, detail: &str) -> Option<Option<Phase>> {
        let mut phases = self.phases();
        if matches!(phases.get(id), Some(Phase::Busy { .. })) {
            return None;
        }
        Some(phases.insert(id.to_string(), Phase::Busy { status, detail: detail.to_string(), steps: None }))
    }

    /// Ends an attempt that changed nothing. How the last one ended stays: a
    /// start that failed keeps its reason and its Start. `notice`, if any, says
    /// why nothing changed, beside that failure or on its own; it replaces an
    /// earlier attempt's notice.
    fn end_unchanged(&self, id: &str, before: Option<Phase>, notice: Option<String>) {
        let after = match (before, notice) {
            (Some(Phase::Failed(failure) | Phase::FailedThen { failure, .. }), Some(notice)) => {
                Some(Phase::FailedThen { failure, notice })
            }
            (_, Some(notice)) => Some(Phase::Notice(notice)),
            (before, None) => before,
        };
        let mut phases = self.phases();
        match after {
            Some(phase) => phases.insert(id.to_string(), phase),
            None => phases.remove(id),
        };
    }

    fn step(&self, id: &str, status: &'static str, detail: &str) {
        self.phases().insert(id.to_string(), Phase::Busy { status, detail: detail.to_string(), steps: None });
    }

    /// Like `step`, at step `at` of `names`, which also says what is under way.
    fn step_at(&self, id: &str, status: &'static str, names: &'static [&'static str], at: usize) {
        let detail = format!("{}…", names[at]);
        self.phases().insert(id.to_string(), Phase::Busy { status, detail, steps: Some(Steps { at, names }) });
    }

    fn end(&self, id: &str, result: Result<(), String>) {
        let mut phases = self.phases();
        match result {
            Ok(()) => phases.remove(id),
            Err(reason) => phases.insert(id.to_string(), Phase::Failed(reason)),
        };
    }

    /// Ends what was under way with the workspace as it was, saying why it
    /// isn't as asked.
    fn end_with_notice(&self, id: &str, notice: String) {
        self.phases().insert(id.to_string(), Phase::Notice(notice));
    }
}

/// Lima's Apple virtualization (vmType vz) and Rosetta for Linux need macOS 13.
const MACOS_MIN: u32 = 13;

/// 64-bit Intel and AMD Windows hosts with WSL from the Microsoft Store.
/// Machines and the Linux download live in the app's local data folder.
fn windows_wsl(app: &AppHandle) -> Option<wsl::Wsl> {
    let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let data = app.path().app_local_data_dir().ok()?;
    Some(wsl::Wsl::new(system.join("System32").join("wsl.exe"), data.join("machines"), data.join("cache")))
}

/// The start screen asks for the free space again (every few seconds while
/// it decides something, and when its window comes back): it's measured as
/// the state is given.
pub fn recheck_space(app: &AppHandle) {
    changed(app);
}

/// Where the person keeps workspaces on Windows: the drive chosen in the WSL
/// setup, which New workspace starts on while it has room.
const WSL_DRIVE: &str = "wslDrive";

/// What the start screen shows of setting WSL up; None where there's
/// nothing to set up (a Mac, or WSL ready and in use).
pub fn wsl_setup_view(app: &AppHandle) -> Option<setup::SetupView> {
    let hosting = hosting(app).inner();
    let setup = hosting.wsl_setup.as_ref()?;
    let drives = choice_of(&setup.wsl().drives(), &preferred_drives(app));
    setup.view(hosting.engine.is_some(), setup.wsl().free_gib(), Some(drives))
}

/// The drives a choice starts on, in order: the one chosen in the WSL setup,
/// then the app's own.
fn preferred_drives(app: &AppHandle) -> Vec<String> {
    let chosen: Option<String> = desktop(app).lock().store.get(WSL_DRIVE);
    let app_drive = std::env::current_exe().ok().and_then(|exe| wsl::drive_name(&exe));
    chosen.into_iter().chain(app_drive).collect()
}

/// Checks this PC for WSL in the background (at start, after an install,
/// removal or Check again).
pub fn spawn_check_wsl(app: &AppHandle) {
    let Some(setup) = hosting(app).inner().wsl_setup.as_ref() else { return };
    if !setup.begin_check() {
        return;
    }
    changed(app);
    let app = app.clone();
    tauri::async_runtime::spawn(async move { check_wsl(&app).await });
}

async fn check_wsl(app: &AppHandle) {
    let Some(setup) = hosting(app).inner().wsl_setup.as_ref() else { return };
    let wsl = setup.wsl().clone();
    let probe = tauri::async_runtime::spawn_blocking(move || wsl.probe()).await.unwrap_or_default();
    setup.checked(probe);
    changed(app);
}

/// Installs WSL, or finishes a partial install, after Windows asks the
/// person; workspaces go on `drive`, which must have room, and WSL's swap
/// file too. A check follows, which usually finds a restart is next.
pub fn spawn_install_wsl(app: &AppHandle, drive: Option<String>) {
    let Some(setup) = hosting(app).inner().wsl_setup.as_ref() else { return };
    let base = match place_on(&setup.wsl().drives(), drive.as_deref()) {
        Ok(base) => base,
        Err(reason) => {
            setup.failed(reason);
            changed(app);
            return;
        }
    };
    // Windows' drive is measured again as Install is pressed: WSL goes on
    // only when it still has room.
    if !setup.begin_install(setup.wsl().free_gib()) {
        changed(app);
        return;
    }
    desktop(app).lock().store.set(WSL_DRIVE, drive);
    changed(app);
    let config = app.path().home_dir().ok().map(|home| home.join(".wslconfig"));
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(setup) = hosting(&app).inner().wsl_setup.as_ref() else { return };
        let wsl = setup.wsl().clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            let result = wsl.install();
            // Not on Windows' own drive: WSL's swap file goes there too. A
            // swap file left in Temp isn't a reason to fail the install.
            if result.is_ok() && wsl::drive_name(&base).is_some_and(|drive| drive != wsl.drive()) {
                if let Some(config) = config {
                    let _ = wsl::Wsl::put_swap_file(&config, &base);
                }
            }
            result
        })
        .await
        .unwrap_or_else(|error| Err(wsl::InstallError::Failed(error.to_string())));
        setup.ended(result);
        check_wsl(&app).await;
    });
}

/// Remove WSL and start over: asked first, in a dialog of the app's own.
pub fn confirm_remove_wsl(app: &AppHandle) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let handle = app.clone();
    let mut dialog = app
        .dialog()
        .message("This uninstalls the WSL program and turns off Virtual Machine Platform and the Windows Subsystem for Linux feature, then Windows needs a restart. Other Linux distributions on this PC, and apps that use WSL such as Docker Desktop, stop working until WSL is installed again; their files stay on disk. Workspaces on this computer can't run until then either.")
        .title("Remove WSL and start over?")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom("Remove WSL".into(), "Cancel".into()));
    if let Some(window) = app.get_window(app::MAIN_WINDOW) {
        dialog = dialog.parent(&window);
    }
    dialog.show(move |confirmed| {
        if confirmed {
            tauri::async_runtime::spawn(async move { remove_wsl(&handle).await });
        }
    });
}

async fn remove_wsl(app: &AppHandle) {
    let Some(setup) = hosting(app).inner().wsl_setup.as_ref() else { return };
    if !setup.begin_remove() {
        changed(app);
        return;
    }
    changed(app);
    let wsl = setup.wsl().clone();
    let result = tauri::async_runtime::spawn_blocking(move || wsl.remove())
        .await
        .unwrap_or_else(|error| Err(wsl::InstallError::Failed(error.to_string())));
    setup.ended(result);
    check_wsl(app).await;
}

/// Restart now, while Windows waits for one to finish WSL. Programs with
/// unsaved work may still hold Windows up, as from the Start menu.
pub fn spawn_restart_for_wsl(app: &AppHandle) {
    let Some(setup) = hosting(app).inner().wsl_setup.as_ref() else { return };
    if !setup.awaits_restart() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = tauri::async_runtime::spawn_blocking(wsl::restart_windows)
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
        if let (Err(reason), Some(setup)) = (result, hosting(&app).inner().wsl_setup.as_ref()) {
            setup.failed(reason);
            changed(&app);
        }
    });
}

/// Reopens the app once WSL is ready without a restart: this run decided at
/// its start that it couldn't host workspaces.
pub fn reopen_for_wsl(app: &AppHandle) {
    if wsl_setup_view(app).is_some_and(|view| view.step == "ready") {
        app.restart();
    }
}

/// What the start screen shows of setting this computer up; None where
/// there's nothing to set up (not Linux, or it has all it needs).
pub fn linux_setup_view(app: &AppHandle) -> Option<linux::SetupView> {
    hosting(app).linux_setup.as_ref()?.view()
}

/// Looks at what this computer has in the background: at start, and every few
/// seconds while the card shows (ui/launcher.js), so what's added or freed
/// elsewhere shows by itself.
pub fn spawn_check_linux(app: &AppHandle) {
    let Some(setup) = hosting(app).inner().linux_setup.as_ref() else { return };
    if !setup.begin_check() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(setup) = hosting(&app).inner().linux_setup.as_ref() else { return };
        setup.checked(probe_linux(setup).await);
        changed(&app);
    });
}

async fn probe_linux(setup: &linux::Setup) -> linux::Probe {
    let home = setup.home().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || linux::probe(&home)).await.expect("looking at the computer never panics")
}

/// Adds what this computer lacks, after its system asks the person.
pub fn spawn_set_up_linux(app: &AppHandle) {
    let Some(setup) = hosting(app).inner().linux_setup.as_ref() else { return };
    let Some(lacking) = setup.begin_install() else { return };
    changed(app);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(setup) = hosting(&app).inner().linux_setup.as_ref() else { return };
        let result = tauri::async_runtime::spawn_blocking(move || linux::set_up(&lacking))
            .await
            .unwrap_or_else(|error| Err(linux::SetUpError::Failed(error.to_string())));
        let probe = probe_linux(setup).await;
        setup.installed(result, probe);
        changed(&app);
    });
}

/// Apple silicon Macs on macOS 13 or later, and Linux on 64-bit Intel and AMD
/// (Möbius's image is only published for those), with the app's own Lima.
/// Development builds can point MOBIUS_LIMACTL at another limactl.
fn hosting_lima(app: &AppHandle) -> Option<lima::Lima> {
    let vm = if cfg!(all(target_os = "macos", target_arch = "aarch64")) && macos_major()? >= MACOS_MIN {
        Vm::Apple
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Vm::Kvm
    } else {
        return None;
    };
    let ours = app.path().home_dir().ok()?.join(".mobius-desktop");
    let bundled = app.path().resource_dir().ok().map(|dir| dir.join("lima")).filter(|dir| dir.is_dir());
    let bundled = match bundled.map(|dir| linux::lasting_lima(dir, &ours.join("lima-program"))).transpose() {
        Ok(dir) => dir.map(|dir| dir.join("bin/limactl")),
        Err(error) => {
            eprintln!("Couldn't copy Lima out of the AppImage: {error}");
            None
        }
    };
    let limactl = if cfg!(debug_assertions) {
        std::env::var_os("MOBIUS_LIMACTL").map(PathBuf::from).or(bundled)
    } else {
        bundled
    }?;
    limactl.is_file().then(|| lima::Lima::new(limactl, ours.join("lima"), vm))
}

/// The Mac's major version (13 for macOS 13.6), as `sw_vers` reports it.
fn macos_major() -> Option<u32> {
    let output = std::process::Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok()?;
    major_version(&String::from_utf8_lossy(&output.stdout))
}

fn major_version(text: &str) -> Option<u32> {
    text.trim().split('.').next()?.parse().ok()
}

fn hosting(app: &AppHandle) -> tauri::State<'_, Hosting> {
    app.state::<Hosting>()
}

fn registry(app: &AppHandle) -> Vec<LocalWorkspace> {
    desktop(app).lock().store.get(REGISTRY).unwrap_or_default()
}

/// Changes the list in one step: read, changed and saved under one lock, so
/// two changes never overwrite each other. It changes only once it is saved
/// on disk; otherwise the reason is returned and nothing changed.
fn update_registry<T>(
    app: &AppHandle,
    change: impl FnOnce(&mut Vec<LocalWorkspace>) -> Result<T, String>,
) -> Result<T, String> {
    let desktop = desktop(app);
    let mut inner = desktop.lock();
    let mut list: Vec<LocalWorkspace> = inner.store.get(REGISTRY).unwrap_or_default();
    let value = change(&mut list)?;
    inner.store.try_set(REGISTRY, Some(&list))?;
    Ok(value)
}

fn find(app: &AppHandle, id: &str) -> Option<LocalWorkspace> {
    registry(app).into_iter().find(|item| item.id == id)
}

/// Why the last New workspace couldn't begin, for the start screen.
pub fn create_failed(app: &AppHandle) -> Option<String> {
    hosting(app).create_failed().clone()
}

/// The start screen's rows, from what the app remembers and what Lima said last.
pub fn views(app: &AppHandle) -> Vec<LocalView> {
    let hosting = hosting(app);
    let phases = hosting.phases().clone();
    let (machines, sizes) = {
        let inventory = hosting.machines();
        (inventory.machines.clone(), inventory.sizes.clone())
    };
    let setup = hosting.setup().clone();
    registry(app)
        .into_iter()
        .map(|item| {
            let mut shown =
                view(&item, phases.get(&item.id), machines.get(&item.machine), sizes.get(&item.machine).copied());
            // Only while Möbius is up to ask for it.
            if shown.status == "running" {
                match setup.get(&item.id) {
                    Some(Setup::Code(code)) => shown.setup_code = Some(code.clone()),
                    Some(Setup::Unknown) => shown.setup_unknown = true,
                    Some(Setup::Done) | None => {}
                }
            }
            shown
        })
        .collect()
}

fn view(item: &LocalWorkspace, phase: Option<&Phase>, machine: Option<&Machine>, size: Option<Size>) -> LocalView {
    let notice = match phase {
        Some(Phase::Notice(notice)) => Some(notice.clone()),
        _ => None,
    };
    let steps = match phase {
        Some(Phase::Busy { steps, .. }) => steps.clone(),
        _ => None,
    };
    let (status, detail) = match (phase, machine) {
        (Some(Phase::Busy { status, detail, .. }), _) => (*status, Some(detail.clone())),
        (Some(Phase::Failed(reason)), _) => ("failed", Some(reason.clone())),
        (Some(Phase::FailedThen { failure, notice }), _) => ("failed", Some(format!("{failure} {notice}"))),
        // Its setup is brought up to date only while it's stopped (`start`).
        (_, Some(Machine::Running)) if notice.is_none() && item.setup < machine::SETUP => {
            ("running", Some(SETUP_PENDING.into()))
        }
        (_, Some(Machine::Running)) => ("running", notice),
        (_, Some(Machine::Stopped)) => ("stopped", notice),
        (_, Some(Machine::Broken)) => ("failed", Some("Its Linux machine is damaged.".into())),
        (_, None) => ("failed", Some("Its Linux machine is missing.".into())),
    };
    LocalView {
        id: item.id.clone(),
        name: item.name.clone(),
        url: item.url(),
        status,
        detail,
        setup_code: None,
        setup_unknown: false,
        size,
        running: machine == Some(&Machine::Running),
        steps,
    }
}

/// The id of the workspace this computer hosts at `url`, if any.
pub fn id_for(app: &AppHandle, url: &str) -> Option<String> {
    let origin = origin_of(app, url)?;
    registry(app).into_iter().find(|item| machine::local_origin(item.port) == origin).map(|item| item.id)
}

/// What opening a workspace this computer hosts should do about signing in.
#[derive(Debug, PartialEq, Eq)]
pub enum SignIn {
    /// Open signed in with this one-use pass.
    With(String),
    /// Open and let the window ask to sign in: there is no owner yet (its setup
    /// code is shown), or Möbius has one that the pass couldn't be minted for
    /// (it may have a browser password, or a retry will mint).
    Ask,
    /// Don't open: the owner couldn't be confirmed and no pass could be minted,
    /// so a desktop-created owner with no browser password would be stranded on
    /// the sign-in page. Keep the launcher, where Open and Check again retry.
    KeepLauncher,
}

/// Given Möbius's owner answer this time (`Some(true)` no owner yet,
/// `Some(false)` has one, `None` couldn't be reached) and whether an ordinary
/// mint (never `--create`) produced a pass, decides what the open should do.
/// A pass means sign in. No owner means ask (its setup code is shown). Owner
/// present but no pass means ask (password login or a retry). Owner unknown and
/// no pass is the only case kept on the launcher, so a recovery Open after a
/// failed status check still tries the mint (above) but never lands a
/// passwordless owner on the sign-in page.
fn decide_sign_in(owner_answer: Option<bool>, pass: Option<String>) -> SignIn {
    match (owner_answer, pass) {
        (Some(true), _) => SignIn::Ask,
        (_, Some(pass)) => SignIn::With(pass),
        (None, None) => SignIn::KeepLauncher,
        (Some(false), None) => SignIn::Ask,
    }
}

/// How to sign in to the workspace this computer hosts at `url`. It re-reads the
/// workspace's owner state first, so a recovery Open right after a sign-in that
/// didn't take (the owner was created but the pass grant or its redemption
/// failed) acts on what Möbius says now, not a stale "no owner yet". It never
/// creates an owner — Create does that itself (`bootstrap_sign_in`) and opens
/// with the pass it got — and so mints only without `--create`: the backend
/// signs in an existing owner and refuses to create one, which is why the mint
/// is safe to try even when the status check couldn't answer.
///
/// The app has host access to the workspace's container (it reads the setup code
/// the same way). It runs `app.desktop_sign_in` inside the container (`MINT`),
/// which prints only the opaque pass. Bounded by `SIGN_IN_PASS_WITHIN`: a mint
/// that stalls gives up.
pub async fn sign_in(app: &AppHandle, url: &str) -> SignIn {
    let Some(id) = id_for(app, url) else { return SignIn::Ask };
    let Some(item) = find(app, &id) else { return SignIn::Ask };
    let owner_answer = update_setup(app, &item).await;
    // No answer can also mean its machine stopped since it was last seen
    // running. Where minting would start it again (WSL), that's asked first.
    if owner_answer.is_none() && hosting(app).one_running_at_a_time() && look(app).await.is_err() {
        return SignIn::KeepLauncher;
    }
    // No point minting when Möbius just said it has no owner: its setup code is
    // shown instead. Otherwise — it has one, or couldn't be reached — try the
    // ordinary mint; it signs in an existing owner and creates none.
    let pass = if owner_answer == Some(true) {
        None
    } else {
        reading_inside(app, &item, |engine, machine| mint_pass(engine, machine, SIGN_IN_PASS_WITHIN, false))
            .await
            .flatten()
    };
    decide_sign_in(owner_answer, pass)
}

/// Creates the owner for a brand-new machine this computer just made, and gives
/// back a one-use pass so Create opens it signed in. Mints with `--create` —
/// only Create does — which the backend uses to bootstrap the owner when there
/// is none yet. None when it couldn't (an older backend without the module,
/// a managed-SSO workspace, or a mint that stalled); Create then leaves the
/// launcher showing the setup code instead of opening the setup form.
async fn bootstrap_sign_in(app: &AppHandle, item: &LocalWorkspace) -> Option<String> {
    reading_inside(app, item, |engine, machine| mint_pass(engine, machine, SIGN_IN_PASS_WITHIN, true)).await.flatten()
}

/// Mints the pass with the backend Möbius chose when it started (it records
/// `platform` or `baked` in /tmp/serving-source after its own checks, which
/// can refuse the platform copy), as the `mobius` user the server runs as.
/// A backend without the module, or no recorded choice, mints nothing (exit
/// 3). `timeout` ends a stalled mint inside the container too, before
/// `SIGN_IN_PASS_WITHIN` gives up on the call.
const MINT: &str = r#"case "$(cat /tmp/serving-source 2>/dev/null)" in
  platform) d=/data/platform/backend ;;
  baked) d=/app/platform-baked/backend ;;
  *) exit 3 ;;
esac
[ -f "$d/app/desktop_sign_in.py" ] || exit 3
cd "$d" || exit 3
unset PYTHONPATH
export PYTHONDONTWRITEBYTECODE=1
exec timeout 8 python3 -m app.desktop_sign_in "$@""#;

/// Mints a pass, and on `create` passes `--create` so the backend bootstraps the
/// owner when there is none yet. Only Create sets it; merely opening a machine
/// never does, so an ordinary Open of an unconfigured machine creates no owner
/// and leaves its setup code intact (`app.desktop_sign_in`).
fn mint_pass(engine: &Engine, machine_name: &str, within: Duration, create: bool) -> Option<String> {
    let mut command = vec!["docker", "exec", "--user", "mobius", "mobius", "sh", "-c", MINT];
    if create {
        // `sh -c SCRIPT $0 $1` makes "$@" the module's arguments (here --create).
        command.extend(["mobius-desktop-sign-in", "--create"]);
    }
    let out = engine.as_root_within(machine_name, &command, within).ok()?;
    let pass = out.trim();
    (!pass.is_empty() && !pass.contains(char::is_whitespace)).then(|| pass.to_string())
}

/// The address's origin when it is one of this computer's workspaces.
pub fn origin_of(app: &AppHandle, url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let origin = parsed.origin().ascii_serialization();
    registry(app).iter().any(|item| machine::local_origin(item.port) == origin).then_some(origin)
}

fn changed(app: &AppHandle) {
    app::publish(app);
}

/// Asks Lima how the machines are, in the background.
pub fn spawn_refresh(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { refresh(&app).await });
}

/// Asks Lima how the machines are now, or says why it couldn't tell.
async fn look(app: &AppHandle) -> Result<(), String> {
    let look = hosting(app).machines().look();
    let listing = blocking_value(app, |engine| engine.machines()).await?;
    if hosting(app).machines().keep_list(look, listing) {
        changed(app);
    }
    Ok(())
}

pub async fn refresh(app: &AppHandle) {
    if !hosting(app).available() {
        return;
    }
    let _ = look(app).await;
    let running: Vec<LocalWorkspace> = {
        let machines = hosting(app).machines().machines.clone();
        registry(app).into_iter().filter(|item| machines.get(&item.machine) == Some(&Machine::Running)).collect()
    };
    for item in &running {
        update_setup(app, item).await;
    }
    // Always, so the start screen's Check again hears back.
    changed(app);
}

/// Whether Möbius in the workspace still waits for its owner; None when it
/// doesn't answer.
async fn needs_owner(port: u16) -> Option<bool> {
    #[derive(Deserialize)]
    struct Status {
        configured: bool,
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let url = format!("{}/api/auth/setup/status", machine::local_origin(port));
    let response = client.get(url).send().await.ok()?;
    let status: Status = response.error_for_status().ok()?.json().await.ok()?;
    Some(!status.configured)
}

/// Asks Möbius whether the workspace has its owner, and reads its setup code
/// while it hasn't. Gives back Möbius's own answer this time: `Some(true)` it
/// still waits for its owner, `Some(false)` it has one, `None` it couldn't be
/// reached — the callers that decide whether to mint need to tell "no owner"
/// from "couldn't tell".
async fn update_setup(app: &AppHandle, item: &LocalWorkspace) -> Option<bool> {
    let answer = needs_owner(item.port).await;
    let before = hosting(app).setup().get(&item.id).cloned();
    let code = if Setup::needs_code(before.as_ref(), answer) {
        // Saved by Möbius in its data folder (backend/app/setup_code.py); readable by root only.
        let command = ["docker", "exec", "mobius", "cat", "/data/setup-code"];
        reading_inside(app, item, move |engine, machine| engine.as_root_within(machine, &command, GUEST_CALL_WITHIN))
            .await
            .and_then(Result::ok)
            .and_then(|text| setup_code(&text))
    } else {
        None
    };
    hosting(app).settle_setup(&item.id, answer, code, || find(app, &item.id).is_some());
    answer
}

/// The code as Möbius saved it (XXXX-XXXX-XXXX-XXXX), or None for anything else.
fn setup_code(text: &str) -> Option<String> {
    let code = text.trim();
    let groups: Vec<&str> = code.split('-').collect();
    let shaped = groups.len() == 4
        && groups.iter().all(|group| group.len() == 4 && group.chars().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit()));
    shaped.then(|| code.to_string())
}

/// Puts a workspace's setup code on the clipboard.
pub fn copy_setup_code(app: &AppHandle, id: &str) {
    let Some(Setup::Code(code)) = hosting(app).setup().get(id).cloned() else { return };
    copy(app, code);
}

/// Through the window's own toolkit: Linux has no program for it that's
/// always there, and Wayland gives the clipboard only to a window.
#[cfg(target_os = "linux")]
fn copy(app: &AppHandle, text: String) {
    let _ = app.run_on_main_thread(move || {
        gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).set_text(&text);
    });
}

#[cfg(not(target_os = "linux"))]
fn copy(_app: &AppHandle, text: String) {
    use std::io::Write;
    let mut command = std::process::Command::new(if cfg!(windows) { "clip.exe" } else { "/usr/bin/pbcopy" });
    command.stdin(std::process::Stdio::piped());
    // No console window for clip.exe (CREATE_NO_WINDOW).
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let copied = command
        .spawn()
        .and_then(|mut child| {
            child.stdin.take().map_or(Ok(()), |mut stdin| stdin.write_all(text.as_bytes()))?;
            child.wait()
        });
    if let Err(error) = copied {
        eprintln!("Couldn't copy the setup code: {error}");
    }
}

async fn blocking(app: &AppHandle, call: impl FnOnce(&Engine) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    blocking_value(app, call).await
}

async fn blocking_value<T: Send + 'static>(
    app: &AppHandle,
    call: impl FnOnce(&Engine) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let engine = hosting(app).engine.clone().ok_or("This computer can't host workspaces.")?;
    tauri::async_runtime::spawn_blocking(move || call(&engine))
        .await
        .map_err(|_| "The app stopped while working on the workspace.".to_string())?
}

/// Reads something inside the workspace's machine without ever starting it
/// (`Hosting::read_inside`). Bound `read`: Stop waits for it.
async fn reading_inside<T: Send + 'static>(
    app: &AppHandle,
    item: &LocalWorkspace,
    read: impl FnOnce(&Engine, &str) -> T + Send + 'static,
) -> Option<T> {
    let (handle, id, machine) = (app.clone(), item.id.clone(), item.machine.clone());
    blocking_value(app, move |engine| Ok(hosting(&handle).read_inside(&id, &machine, || read(engine, &machine))))
        .await
        .ok()
        .flatten()
}

/// Waits off the main thread for `Hosting::wait_for_reads`.
async fn wait_for_reads(app: &AppHandle, id: &str) {
    let (handle, id) = (app.clone(), id.to_string());
    let _ = tauri::async_runtime::spawn_blocking(move || hosting(&handle).wait_for_reads(&id)).await;
}

/// Lines on the app's output (the terminal under `npm start`) for one start or
/// creation of a workspace, each with the seconds since it began.
struct Progress {
    label: String,
    since: std::time::Instant,
}

impl Progress {
    fn begin(item: &LocalWorkspace, what: impl std::fmt::Display) -> Self {
        let progress = Self { label: format!("{} ({})", item.name, item.machine), since: std::time::Instant::now() };
        progress.note(what);
        progress
    }

    fn note(&self, what: impl std::fmt::Display) {
        eprintln!("[local {}] +{:.1}s {what}", self.label, self.since.elapsed().as_secs_f64());
    }

    fn end(&self, result: &Result<(), String>) {
        match result {
            Ok(()) => self.note("Möbius is ready"),
            Err(error) => self.note(format_args!("failed: {error}")),
        }
    }
}

/// What one look at Möbius's /api/ready found, in a few words.
fn readiness(answer: &Result<reqwest::StatusCode, reqwest::Error>) -> String {
    match answer {
        Ok(status) if status.is_success() => "Möbius answers".into(),
        Ok(status) => format!("Möbius answers {status}, not ready yet"),
        Err(error) if error.is_connect() => "nothing answers on its port yet".into(),
        Err(error) if error.is_timeout() => "no answer within 5 s".into(),
        Err(error) => format!("can't reach Möbius: {error}"),
    }
}

/// Waits until Möbius in the machine answers. `answering` is called once,
/// when something first answers on its port: Möbius is up, getting ready.
async fn wait_ready(port: u16, within: Duration, progress: &Progress, mut answering: impl FnMut()) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|error| error.to_string())?;
    let url = format!("{}/api/ready", machine::local_origin(port));
    let deadline = std::time::Instant::now() + within;
    // Said when it changes, not every few seconds.
    let mut last = String::new();
    let mut answered = false;
    while std::time::Instant::now() < deadline {
        let answer = client.get(&url).send().await.map(|response| response.status());
        if answer.is_ok() && !std::mem::replace(&mut answered, true) {
            answering();
        }
        let found = readiness(&answer);
        if found != last {
            progress.note(&found);
            last = found;
        }
        if answer.is_ok_and(|status| status.is_success()) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    Err("Möbius didn't start in time. Try Start again; if it keeps failing, delete the workspace and create it again.".into())
}

/// A short random id: also the machine's name, so it stays short (see Lima::home).
fn new_id() -> String {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("the computer has no random source");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The sizes a new local workspace may take on this computer, and the one the
/// start screen proposes (ui/launcher.js shows these as the form's limits).
/// None where workspaces aren't given a size (WSL): the form doesn't ask.
pub fn size_bounds(app: &AppHandle) -> Option<machine::SizeBounds> {
    hosting(app).sizes().then(machine::SizeBounds::for_host)
}

/// Asks whether the machine of workspace `id` (None: a new one) may start
/// (`Hosting::ask_to_start`).
async fn ask_to_start<'a>(app: &'a AppHandle, id: Option<&str>, name: &str) -> Admission<'a> {
    hosting(app).inner().ask_to_start(id, name, look(app), || registry(app)).await
}

/// What the New workspace form offers where workspaces can go on any drive
/// (WSL): each of the computer's drives, whether it has room, and the one to
/// start on. None where they can't (Lima).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveChoice {
    /// The free space a new workspace needs on its drive, in GB.
    pub needs_gib: u32,
    pub drives: Vec<DriveView>,
    /// The drive the form starts on: none when no drive has room.
    pub suggested: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveView {
    pub name: String,
    pub free_gib: u64,
    /// Whether it has the room a workspace needs; the form can't choose it otherwise.
    pub enough: bool,
}

pub fn drive_choice(app: &AppHandle) -> Option<DriveChoice> {
    let drives = hosting(app).engine.as_ref()?.drives()?;
    Some(choice_of(&drives, &preferred_drives(app)))
}

/// Each drive with whether it has room, starting on the first of
/// `preferred` that has, or else on the one with the most free space that does.
fn choice_of(drives: &[wsl::Drive], preferred: &[String]) -> DriveChoice {
    let roomy = |drive: &&wsl::Drive| drive.free_gib >= u64::from(machine::MIN_DISK_GIB);
    let suggested = preferred
        .iter()
        .find_map(|name| drives.iter().filter(roomy).find(|drive| name.eq_ignore_ascii_case(&drive.name)))
        .or_else(|| drives.iter().filter(roomy).max_by_key(|drive| drive.free_gib))
        .map(|drive| drive.name.clone());
    DriveChoice {
        needs_gib: machine::MIN_DISK_GIB,
        drives: drives
            .iter()
            .map(|drive| DriveView { name: drive.name.clone(), free_gib: drive.free_gib, enough: roomy(&drive) })
            .collect(),
        suggested,
    }
}

/// Where a workspace on drive `chosen` goes, asked again as it's made (space
/// changes), or why it can't go there.
fn place_on(drives: &[wsl::Drive], chosen: Option<&str>) -> Result<PathBuf, String> {
    let chosen = chosen.ok_or("Choose a drive for it.")?;
    let drive = drives
        .iter()
        .find(|drive| drive.name.eq_ignore_ascii_case(chosen))
        .ok_or_else(|| format!("{chosen} isn't there any more. Choose another drive."))?;
    let needs = machine::MIN_DISK_GIB;
    if drive.free_gib < u64::from(needs) {
        return Err(format!(
            "{} has {} GB free, and a workspace needs {needs} GB. Choose another drive or free up space.",
            drive.name, drive.free_gib
        ));
    }
    Ok(drive.base.clone())
}

/// Creates a workspace on this computer at the chosen `size` (on `drive`,
/// where workspaces can go on any drive: WSL) and opens it once Möbius
/// answers, unless its setup code has to be copied first: then the start
/// screen shows it.
pub fn spawn_create(app: &AppHandle, name: String, size: Size, drive: Option<String>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { create(&app, name, size, drive).await });
}

async fn create(app: &AppHandle, name: String, size: Size, drive: Option<String>) {
    if !hosting(app).available() {
        return;
    }
    let name = clean_name(&name);
    // Made and started in one go, so only while no other one runs or starts
    // (WSL). The slot is kept to the end of this, whichever way it goes.
    let slot = match ask_to_start(app, None, &name).await {
        Admission::Go(slot) => slot,
        Admission::No(reason) => {
            *hosting(app).create_failed() = Some(format!("The workspace wasn't created. {reason}"));
            changed(app);
            return;
        }
        Admission::Already => return,
    };
    // Asked before anything is made: what the computer has may have changed
    // since the start screen offered it (Linux).
    if let Err(reason) = blocking(app, |engine| engine.check_new()).await {
        *hosting(app).create_failed() = Some(format!("The workspace wasn't created. {reason}"));
        changed(app);
        return;
    }
    // Never on a drive without room, whatever the start screen sent.
    let base = match hosting(app).engine.as_ref().and_then(Engine::drives) {
        None => None,
        Some(drives) => match place_on(&drives, drive.as_deref()) {
            Ok(base) => Some(base),
            Err(reason) => {
                *hosting(app).create_failed() = Some(format!("The workspace wasn't created. {reason}"));
                changed(app);
                return;
            }
        },
    };
    // Never beyond what this computer can give, whatever the start screen sent.
    let size = size.clamped(&machine::SizeBounds::for_host());
    // Saved first, so a workspace that fails halfway can still be seen and
    // deleted. Lima isn't asked for a machine the app couldn't remember.
    let reserved = update_registry(app, |list| {
        let taken: Vec<u16> = list.iter().map(|item| item.port).collect();
        let port = machine::free_port(&taken).ok_or("No free port on this computer for the workspace.")?;
        let id = new_id();
        let item = LocalWorkspace { id: id.clone(), name, machine: format!("m-{id}"), port, setup: 0 };
        list.push(item.clone());
        Ok(item)
    });
    *hosting(app).create_failed() =
        reserved.as_ref().err().map(|reason| format!("The workspace wasn't created. {reason}"));
    if let Ok(item) = &reserved {
        if hosting(app).begin(&item.id, "creating", "") {
            hosting(app).step_at(&item.id, "creating", CREATE_STEPS, 0);
        }
    }
    changed(app);
    let Ok(item) = reserved else { return };
    if let Some(slot) = &slot {
        slot.is_for(&item.id);
    }
    let (id, port) = (item.id.clone(), item.port);
    let ticket = hosting(app).ticket(&id);
    let Size { cpus, memory_gib, disk_gib } = size;
    let progress = Progress::begin(
        &item,
        format_args!("creating: {cpus} CPUs, {memory_gib} GiB memory, {disk_gib} GiB disk, port {port}"),
    );

    let machine_name = item.machine.clone();
    let mut result = blocking(app, move |engine| engine.create(&machine_name, size, port, base.as_deref())).await;
    if result.is_ok() {
        // Only now: until then a Start has to finish it first.
        remember_setup(app, &id, &progress);
        progress.note("machine created; starting it and installing Docker");
        hosting(app).step_at(&id, "creating", CREATE_STEPS, 1);
        changed(app);
        let machine_name = item.machine.clone();
        result = blocking(app, move |engine| engine.start(&machine_name)).await;
        if result.is_ok() {
            hosting(app).machines().keep_change(&item.machine, Machine::Running);
        }
    }
    if result.is_ok() {
        progress.note("machine started; waiting for Möbius (downloading it the first time)");
        hosting(app).step_at(&id, "creating", CREATE_STEPS, 2);
        changed(app);
        result = wait_ready(port, FIRST_READY_WITHIN, &progress, || {
            hosting(app).step_at(&id, "creating", CREATE_STEPS, 3);
            changed(app);
        })
        .await;
    }
    progress.end(&result);
    let ready = result.is_ok();
    hosting(app).end(&id, result);
    refresh(app).await;
    // A machine just made on this computer creates its owner and opens signed in:
    // bootstrap_sign_in mints with --create (only Create does), which the backend
    // uses to make the owner when there is none yet. Reconcile what we know of
    // setup either way, so the launcher reflects it.
    if ready {
        let pass = bootstrap_sign_in(app, &item).await;
        update_setup(app, &item).await;
        changed(app);
        // Open signed in with that pass. If none was minted — an older backend,
        // a managed-SSO workspace, or a mint that stalled — don't open the setup
        // form over the launcher: leave it showing the setup code (or Check
        // again), where the owner can still set their own credentials.
        if pass.is_some() {
            app::spawn_open_local_workspace(app, item.url(), ticket, pass);
        }
    }
}

/// "My Mac" ("My PC" on Windows and Linux) when empty; at most NAME_MAX characters, on one line.
fn clean_name(name: &str) -> String {
    let one_line: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = one_line.chars().take(NAME_MAX).collect();
    if short.is_empty() {
        if cfg!(target_os = "macos") { "My Mac" } else { "My PC" }.into()
    } else {
        short
    }
}

/// Starts a stopped workspace, then opens it if `open`, unless its setup code
/// has to be seen first.
pub fn spawn_start(app: &AppHandle, id: String, open: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { start(&app, &id, open).await });
}

async fn start(app: &AppHandle, id: &str, open: bool) {
    let Some(item) = find(app, id) else { return };
    // Looks at what Lima says now, not at the last look: a running machine
    // isn't started again. Where only one may run, the slot this got is kept to
    // the end, when the machine shows as running or its failure was looked into.
    let admission = ask_to_start(app, Some(id), &item.name).await;
    // As remembered now: a creation may have just finished it.
    let Some(item) = find(app, id) else { return };
    let (from, _slot) = match hosting(app).inner().start_from(&item, admission) {
        Ok(Some(start)) => start,
        Ok(None) => return,
        Err(reason) => {
            if let Some(before) = hosting(app).begin_from(id, "starting", "Starting…") {
                hosting(app).end_unchanged(id, before, Some(reason));
            }
            changed(app);
            return;
        }
    };
    let (running, unfinished) = (from == StartFrom::Running, from == StartFrom::Unfinished);
    if !hosting(app).begin(id, "starting", "Starting…") {
        return;
    }
    // A machine that already runs has its first step behind it.
    hosting(app).step_at(id, "starting", START_STEPS, if running { 1 } else { 0 });
    let ticket = hosting(app).ticket(id);
    changed(app);
    let progress = Progress::begin(&item, "starting");
    let mut result = Ok(());
    if running {
        // Möbius may be stopped in a running machine (a Stop whose machine
        // didn't stop): docker doesn't bring back a container it was told to
        // stop, so start it. A no-op when it runs. One that isn't made yet is
        // left to the machine's own service, once its setup got through: on
        // WSL the start this runs from may have failed in it.
        progress.note("machine already running; starting Möbius in it");
        let machine_name = item.machine.clone();
        let started = blocking_value(app, move |engine| {
            engine.as_root_within(&machine_name, &["docker", "start", "mobius"], GUEST_CALL_WITHIN)
        })
        .await;
        if let Err(reason) = started {
            progress.note(format_args!("Möbius wasn't started: {reason}"));
            let machine_name = item.machine.clone();
            result = blocking(app, move |engine| engine.set_up_again(&machine_name)).await;
        }
    } else {
        if unfinished {
            progress.note("finishing the machine, whose creation was interrupted");
            let (machine_name, port) = (item.machine.clone(), item.port);
            result = blocking(app, move |engine| engine.finish(&machine_name, port)).await;
            if result.is_ok() {
                remember_setup(app, id, &progress);
            }
        } else {
            bring_setup_up_to_date(app, &item, &progress).await;
        }
        if result.is_ok() {
            progress.note("starting the machine");
            let machine_name = item.machine.clone();
            result = blocking(app, move |engine| engine.start(&machine_name)).await;
        }
        if result.is_ok() {
            hosting(app).machines().keep_change(&item.machine, Machine::Running);
            progress.note("machine started");
            hosting(app).step_at(id, "starting", START_STEPS, 1);
            changed(app);
        }
    }
    if result.is_ok() {
        progress.note(format_args!("waiting for Möbius on port {}", item.port));
        // One just finished downloads Möbius now, as a new one does.
        let within = if unfinished { FIRST_READY_WITHIN } else { READY_WITHIN };
        result = wait_ready(item.port, within, &progress, || {}).await;
    }
    progress.end(&result);
    let ready = result.is_ok();
    hosting(app).end(id, result);
    refresh(app).await;
    // Also the last workspace, reopened at launch. Start never creates an owner:
    // an older machine without one still shows its setup code (opens_when_ready),
    // and the open mints only once Möbius has its owner.
    if ready && open && hosting(app).opens_when_ready(id) {
        app::spawn_open_local_workspace(app, item.url(), ticket, None);
    }
}

/// Gives a stopped machine made by an older version the current setup script
/// (machine::SETUP), which its start then runs: Möbius from the layout Möbius
/// keeps, with its update helper. A failed edit leaves the machine as it was,
/// still starting with the setup it had, and the next start tries again.
async fn bring_setup_up_to_date(app: &AppHandle, item: &LocalWorkspace, progress: &Progress) {
    if item.setup >= machine::SETUP {
        return;
    }
    progress.note(format_args!("giving the machine setup {} (it had {})", machine::SETUP, item.setup));
    let (machine_name, port) = (item.machine.clone(), item.port);
    match blocking(app, move |engine| engine.reprovision(&machine_name, port)).await {
        Ok(()) => remember_setup(app, &item.id, progress),
        Err(reason) => progress.note(format_args!("the setup wasn't updated: {reason}")),
    }
}

/// Remembers that the workspace's machine has the current setup.
fn remember_setup(app: &AppHandle, id: &str, progress: &Progress) {
    let saved = update_registry(app, |list| {
        if let Some(entry) = list.iter_mut().find(|entry| entry.id == id) {
            entry.setup = machine::SETUP;
        }
        Ok(())
    });
    if let Err(reason) = saved {
        progress.note(format_args!("the new setup wasn't remembered: {reason}"));
    }
}

/// Opens a local workspace, starting it first when it isn't running.
pub fn open(app: &AppHandle, id: &str) {
    let Some(item) = find(app, id) else { return };
    // Taken first: a Stop or Delete that begins after it cancels it; one that
    // began before is still under way, or has kept its result, below.
    let ticket = hosting(app).ticket(id);
    match hosting(app).admit_open(id, &item.machine) {
        // Open never creates an owner. It works out how to sign in from the
        // current owner state (`sign_in`): a fresh pass when Möbius has one —
        // recovering a sign-in that didn't take — the setup code when it has
        // none, and the launcher kept when it can't be reached.
        Some(true) => app::spawn_open_local_workspace(app, item.url(), ticket, None),
        Some(false) => spawn_start(app, id.to_string(), true),
        None => {}
    }
}

pub fn spawn_stop(app: &AppHandle, id: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { stop(&app, &id).await });
}

async fn stop(app: &AppHandle, id: &str) {
    let Some(item) = find(app, id) else { return };
    if !hosting(app).begin(id, "stopping", "Stopping…") {
        return;
    }
    let mobius_first = hosting(app).engine.as_ref().is_some_and(Engine::stops_mobius_first);
    hosting(app).step_at(id, "stopping", STOP_STEPS, if mobius_first { 0 } else { 1 });
    // An open Start promised earlier must not show the stopped workspace.
    hosting(app).cancel_opens(id);
    close_if_open(app, &item);
    changed(app);
    let progress = Progress::begin(&item, "stopping");
    wait_for_reads(app, id).await;
    let (handle, row, machine_name) = (app.clone(), id.to_string(), item.machine.clone());
    let result = blocking(app, move |engine| {
        stop_machine(engine, &machine_name, &progress, || {
            hosting(&handle).step_at(&row, "stopping", STOP_STEPS, 1);
            changed(&handle);
        })
    })
    .await;
    // Kept before the row stops being busy, so no older or failed look at
    // Lima can show it running again.
    if result.is_ok() {
        hosting(app).machines().keep_change(&item.machine, Machine::Stopped);
    }
    hosting(app).end(id, result);
    refresh(app).await;
}

/// Stops a workspace's machine: Möbius in it first, where that can't start a
/// machine that has already stopped, so it shuts down in its own time (docker's
/// 10 s). `then` is called before the machine itself is stopped.
fn stop_machine(engine: &Engine, name: &str, progress: &Progress, then: impl FnOnce()) -> Result<(), String> {
    if engine.stops_mobius_first() {
        // A Möbius that is already gone has nothing to stop here: the machine
        // is stopped anyway. Bounded: a guest call that never returns must not
        // keep the machine running.
        match engine.as_root_within(name, &["docker", "stop", "mobius"], GUEST_CALL_WITHIN) {
            Ok(_) => progress.note("Möbius stopped"),
            Err(reason) => progress.note(format_args!("Möbius wasn't stopped first: {reason}")),
        }
        then();
    }
    let result = engine.stop(name);
    match &result {
        Ok(()) => progress.note("machine stopped"),
        Err(reason) => progress.note(format_args!("failed: {reason}")),
    }
    result
}

fn close_if_open(app: &AppHandle, item: &LocalWorkspace) {
    let open_here = desktop(app)
        .lock()
        .current
        .as_ref()
        .is_some_and(|current| current.origin == machine::local_origin(item.port));
    if open_here {
        app::close_workspace(app);
    }
}

pub fn spawn_resize(app: &AppHandle, id: String, ask: ResizeRequest) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { resize(&app, &id, ask).await });
}

/// Gives a workspace new processors, memory and disk. Lima changes only a
/// stopped machine, so a running workspace is stopped, resized and started
/// again, and only when Resize said so ("Save and restart"). Its data stays,
/// and its disk only grows. A size Lima refuses leaves the workspace as it
/// was, running again if it was running, and says so. A Resize that changes
/// nothing leaves the workspace and its row as they were.
async fn resize(app: &AppHandle, id: &str, ask: ResizeRequest) {
    let Some(item) = find(app, id) else { return };
    if ask.size == ask.from {
        return;
    }
    let Some(before) = hosting(app).begin_from(id, "resizing", "Checking its size…") else { return };
    changed(app);
    // What Lima says now, read within this attempt: whether it runs, and how
    // big its settings make it. A failed read isn't taken for the present size.
    let look = hosting(app).machines().look();
    let listing = blocking_value(app, |engine| engine.machines()).await.ok();
    if let Some(listing) = &listing {
        hosting(app).machines().keep_list(look, listing.clone());
    }
    let (size, running) = match plan_resize(listing.as_ref(), &item.machine, &ask, &machine::SizeBounds::for_host()) {
        ResizePlan::Change { size, running } => (size, running),
        ResizePlan::Keep => {
            hosting(app).end_unchanged(id, before, None);
            changed(app);
            return;
        }
        ResizePlan::Refuse(notice) => {
            hosting(app).end_unchanged(id, before, Some(notice));
            changed(app);
            return;
        }
    };
    let first = if running { "Stopping to change its size…" } else { "Changing its size…" };
    hosting(app).step(id, "resizing", first);
    // An open promised earlier must not show the workspace while it stops.
    hosting(app).cancel_opens(id);
    close_if_open(app, &item);
    changed(app);
    let Size { cpus, memory_gib, disk_gib } = size;
    let progress =
        Progress::begin(&item, format_args!("resizing to {cpus} CPUs, {memory_gib} GiB memory, {disk_gib} GiB disk"));

    if running {
        let machine_name = item.machine.clone();
        if let Err(reason) = blocking(app, move |engine| engine.stop(&machine_name)).await {
            progress.end(&Err(reason.clone()));
            hosting(app).end(id, Err(format!("Its size wasn't changed: it couldn't be stopped. {reason}")));
            refresh(app).await;
            return;
        }
        hosting(app).machines().keep_change(&item.machine, Machine::Stopped);
        progress.note("machine stopped");
        hosting(app).step(id, "resizing", "Changing its size…");
        changed(app);
    }

    let machine_name = item.machine.clone();
    let refused = blocking(app, move |engine| engine.resize(&machine_name, size)).await.err();
    // Its size from now on, even if the look below fails; unknown after a
    // failed edit, until Lima is asked again (Resize isn't offered meanwhile).
    hosting(app).machines().keep_size(&item.machine, refused.is_none().then_some(size));
    match &refused {
        None => progress.note("size changed"),
        Some(reason) => progress.note(format_args!("size refused: {reason}")),
    }
    let refused = refused.map(|reason| format!("Its size wasn't changed. {reason}"));

    let mut started = Ok(());
    if running {
        let detail = if refused.is_none() { "Starting with its new size…" } else { "Starting it again…" };
        hosting(app).step(id, "resizing", detail);
        changed(app);
        let machine_name = item.machine.clone();
        started = blocking(app, move |engine| engine.start(&machine_name)).await;
        if started.is_ok() {
            hosting(app).machines().keep_change(&item.machine, Machine::Running);
            progress.note(format_args!("machine started; waiting for Möbius on port {}", item.port));
            started = wait_ready(item.port, READY_WITHIN, &progress, || {}).await;
        }
        progress.end(&started);
    }
    match (refused, started) {
        (None, started) => hosting(app).end(id, started),
        (Some(refused), Ok(())) => hosting(app).end_with_notice(id, refused),
        (Some(refused), Err(reason)) => {
            hosting(app).end(id, Err(format!("{refused} It didn't start again either: {reason}")))
        }
    }
    refresh(app).await;
}

/// Asks first: deleting removes everything in the workspace from this computer.
pub fn confirm_delete(app: &AppHandle, id: String) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let Some(item) = find(app, &id) else { return };
    let handle = app.clone();
    let mut dialog = app
        .dialog()
        .message("Its chats, apps, files and settings on this computer are deleted too. This can't be undone.")
        .title(format!("Delete “{}”?", item.name))
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom("Delete".into(), "Cancel".into()));
    if let Some(window) = app.get_window(app::MAIN_WINDOW) {
        dialog = dialog.parent(&window);
    }
    dialog.show(move |confirmed| {
        if confirmed {
            tauri::async_runtime::spawn(async move { delete(&handle, &id).await });
        }
    });
}

async fn delete(app: &AppHandle, id: &str) {
    let Some(item) = find(app, id) else { return };
    if !hosting(app).begin(id, "deleting", "Deleting…") {
        return;
    }
    hosting(app).cancel_opens(id);
    close_if_open(app, &item);
    changed(app);
    wait_for_reads(app, id).await;
    // Asked now, not taken from the last look (empty before the first one):
    // the row is forgotten only once the machine is deleted or surely gone.
    // When that can't be told, nothing is deleted or forgotten and Delete can
    // be tried again.
    let machine_name = item.machine.clone();
    let result = match blocking_value(app, move |engine| engine.has(&machine_name)).await {
        Ok(true) => {
            let machine_name = item.machine.clone();
            blocking(app, move |engine| engine.delete(&machine_name)).await
        }
        Ok(false) => Ok(()),
        Err(reason) => Err(format!("Nothing was deleted: it isn't clear whether its Linux machine exists. {reason}")),
    };
    let result = result.and_then(|()| {
        update_registry(app, |list| {
            list.retain(|other| other.id != id);
            Ok(())
        })
    });
    if result.is_ok() {
        hosting(app).setup().remove(id);
    }
    hosting(app).end(id, result);
    refresh(app).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> LocalWorkspace {
        LocalWorkspace {
            id: "1a2b3c4d".into(),
            name: "My Mac".into(),
            machine: "m-1a2b3c4d".into(),
            port: 41234,
            setup: machine::SETUP,
        }
    }

    fn drive(name: &str, free_gib: u64) -> wsl::Drive {
        wsl::Drive { name: name.into(), free_gib, base: PathBuf::from(format!("{name}/Mobius workspaces")) }
    }

    #[test]
    fn the_form_starts_on_the_apps_drive_when_it_has_room_or_else_the_roomiest() {
        let drives = [drive("C:", 3), drive("D:", 120), drive("E:", 400)];
        let on_d = choice_of(&drives, &["D:".into()]);
        assert_eq!(on_d.suggested.as_deref(), Some("D:"));
        assert_eq!(on_d.needs_gib, machine::MIN_DISK_GIB);
        let enough: Vec<bool> = on_d.drives.iter().map(|drive| drive.enough).collect();
        assert_eq!(enough, [false, true, true]);
        // The app's drive is full: the roomiest drive with room.
        assert_eq!(choice_of(&drives, &["C:".into()]).suggested.as_deref(), Some("E:"));
        // No drive has room: none to start on.
        assert_eq!(choice_of(&[drive("C:", 3), drive("D:", 15)], &["D:".into()]).suggested, None);
    }

    #[test]
    fn a_workspace_is_only_made_on_a_drive_that_still_has_room() {
        let drives = [drive("C:", 3), drive("D:", 120)];
        assert_eq!(place_on(&drives, Some("d:")), Ok(PathBuf::from("D:/Mobius workspaces")));
        assert_eq!(
            place_on(&drives, Some("C:")),
            Err(format!(
                "C: has 3 GB free, and a workspace needs {} GB. Choose another drive or free up space.",
                machine::MIN_DISK_GIB
            ))
        );
        assert_eq!(place_on(&drives, Some("F:")), Err("F: isn't there any more. Choose another drive.".into()));
        assert_eq!(place_on(&drives, None), Err("Choose a drive for it.".into()));
    }

    #[test]
    fn work_under_way_shows_over_what_lima_last_said() {
        let busy = Phase::Busy { status: "stopping", detail: "Stopping…".into(), steps: None };
        let shown = view(&item(), Some(&busy), Some(&Machine::Running), None);
        assert_eq!((shown.status, shown.detail.as_deref()), ("stopping", Some("Stopping…")));
    }

    #[test]
    fn a_start_shows_which_of_its_steps_is_under_way() {
        let starting = Phase::Busy {
            status: "starting",
            detail: "Starting Möbius…".into(),
            steps: Some(Steps { at: 1, names: START_STEPS }),
        };
        let shown = view(&item(), Some(&starting), Some(&Machine::Running), None);
        assert_eq!(shown.steps, Some(Steps { at: 1, names: START_STEPS }));
        // Nothing under way, no steps.
        assert_eq!(view(&item(), None, Some(&Machine::Running), None).steps, None);
    }

    #[test]
    fn a_running_workspace_with_an_older_setup_says_how_to_finish_it() {
        let older = LocalWorkspace { setup: 0, ..item() };
        let running = view(&older, None, Some(&Machine::Running), None);
        assert_eq!((running.status, running.detail.as_deref()), ("running", Some(SETUP_PENDING)));
        // Stopped, its next start brings it up to date: nothing to say.
        assert_eq!(view(&older, None, Some(&Machine::Stopped), None).detail, None);
        // Up to date, nothing either; and a notice of its own still shows.
        assert_eq!(view(&item(), None, Some(&Machine::Running), None).detail, None);
        let notice = Phase::Notice("Its size wasn't changed. no".into());
        assert_eq!(
            view(&older, Some(&notice), Some(&Machine::Running), None).detail.as_deref(),
            Some("Its size wasn't changed. no")
        );
    }

    #[test]
    fn a_workspace_remembered_before_setups_were_counted_has_setup_zero() {
        let old: LocalWorkspace =
            serde_json::from_str(r#"{"id":"1a2b3c4d","name":"My Mac","machine":"m-1a2b3c4d","port":41234}"#).unwrap();
        assert_eq!(old.setup, 0);
    }

    #[test]
    fn a_failed_attempt_keeps_its_reason_until_the_next_one() {
        let failed = Phase::Failed("no space left".into());
        let shown = view(&item(), Some(&failed), Some(&Machine::Stopped), None);
        assert_eq!((shown.status, shown.detail.as_deref()), ("failed", Some("no space left")));
    }

    #[test]
    fn a_refused_size_is_said_while_the_status_follows_lima() {
        let notice = Phase::Notice("Its size wasn't changed. no".into());
        let running = view(&item(), Some(&notice), Some(&Machine::Running), None);
        assert_eq!((running.status, running.detail.as_deref()), ("running", Some("Its size wasn't changed. no")));
        let stopped = view(&item(), Some(&notice), Some(&Machine::Stopped), None);
        assert_eq!(stopped.status, "stopped");
        // A machine that is gone or damaged still says so.
        assert_eq!(view(&item(), Some(&notice), None, None).status, "failed");
        // Nothing is under way: the next attempt can begin.
        let hosting = Hosting::with(None);
        hosting.end_with_notice("a", "Its size wasn't changed.".into());
        assert!(hosting.begin("a", "resizing", "Changing its size…"));
    }

    #[test]
    fn the_size_shown_is_limas() {
        let size = Size { cpus: 4, memory_gib: 6, disk_gib: 100 };
        assert_eq!(view(&item(), None, Some(&Machine::Stopped), Some(size)).size, Some(size));
        assert_eq!(view(&item(), None, Some(&Machine::Stopped), None).size, None);
        let mut inventory = Inventory::default();
        let look = inventory.look();
        let listing = Listing {
            machines: HashMap::from([("m-1".to_string(), Machine::Stopped)]),
            sizes: HashMap::from([("m-1".to_string(), size)]),
        };
        assert!(inventory.keep_list(look, listing));
        // The app's own Start doesn't forget it.
        inventory.keep_change("m-1", Machine::Running);
        assert_eq!(inventory.size("m-1"), Some(size));
    }

    fn bounds() -> machine::SizeBounds {
        let min = Size { cpus: 2, memory_gib: 4, disk_gib: 16 };
        machine::SizeBounds { min, max: Size { cpus: 8, memory_gib: 12, disk_gib: 256 }, default: min }
    }

    fn lima_says(machine: Machine, size: Size) -> Listing {
        Listing {
            machines: HashMap::from([("m-1".to_string(), machine)]),
            sizes: HashMap::from([("m-1".to_string(), size)]),
        }
    }

    #[test]
    fn a_resize_never_puts_back_values_nobody_touched() {
        let opened = Size { cpus: 4, memory_gib: 6, disk_gib: 64 };
        // Only the disk was raised in a form opened at 4 / 6…
        let ask = ResizeRequest { size: Size { disk_gib: 100, ..opened }, from: opened, restart: false };
        // …while the workspace became 6 / 10 elsewhere: nothing is changed.
        let newer = Size { cpus: 6, memory_gib: 10, disk_gib: 64 };
        let plan = plan_resize(Some(&lima_says(Machine::Stopped, newer)), "m-1", &ask, &bounds());
        assert!(matches!(plan, ResizePlan::Refuse(ref why) if why.contains("changed after Resize was opened")));
        // A read that fails isn't taken for the size either.
        let plan = plan_resize(None, "m-1", &ask, &bounds());
        assert!(matches!(plan, ResizePlan::Refuse(ref why) if why.contains("didn't say how big")));
        let unlisted = Listing { sizes: HashMap::new(), ..lima_says(Machine::Stopped, opened) };
        assert!(matches!(plan_resize(Some(&unlisted), "m-1", &ask, &bounds()), ResizePlan::Refuse(_)));
        // Still the size it opened at: changed.
        let plan = plan_resize(Some(&lima_says(Machine::Stopped, opened)), "m-1", &ask, &bounds());
        assert_eq!(plan, ResizePlan::Change { size: ask.size, running: false });
    }

    #[test]
    fn a_size_known_after_an_edit_outlives_a_failed_or_older_look() {
        let old = Size { cpus: 4, memory_gib: 6, disk_gib: 64 };
        let new = Size { cpus: 6, memory_gib: 10, disk_gib: 100 };
        let mut inventory = Inventory::default();
        let first = inventory.look();
        assert!(inventory.keep_list(first, lima_says(Machine::Stopped, old)));
        // A refresh begins before the edit and ends after it.
        let before_edit = inventory.look();
        inventory.keep_size("m-1", Some(new));
        // The look after the edit fails: the next Resize opens at the new size.
        let _failed = inventory.look();
        assert_eq!(inventory.size("m-1"), Some(new));
        // The earlier look, still holding the old size, is dropped.
        assert!(!inventory.keep_list(before_edit, lima_says(Machine::Stopped, old)));
        assert_eq!(inventory.size("m-1"), Some(new));
        // After a failed edit the size is unknown, so Resize isn't offered,
        // until a look succeeds.
        inventory.keep_size("m-1", None);
        assert_eq!(inventory.size("m-1"), None);
        assert_eq!(view(&item(), None, Some(&Machine::Stopped), inventory.size("m-1")).size, None);
        let after = inventory.look();
        assert!(inventory.keep_list(after, lima_says(Machine::Stopped, new)));
        assert_eq!(inventory.size("m-1"), Some(new));
    }

    #[test]
    fn a_running_workspace_restarts_only_when_the_form_said_so() {
        let now = Size { cpus: 4, memory_gib: 6, disk_gib: 64 };
        let bigger = Size { memory_gib: 8, ..now };
        let save = ResizeRequest { size: bigger, from: now, restart: false };
        // The form said "Save" (the row said "Didn't work", or it was stopped
        // then), but Lima says it runs: it isn't stopped.
        let plan = plan_resize(Some(&lima_says(Machine::Running, now)), "m-1", &save, &bounds());
        assert!(matches!(plan, ResizePlan::Refuse(ref why) if why.contains("save and restart")));
        let restart = ResizeRequest { restart: true, ..save };
        let plan = plan_resize(Some(&lima_says(Machine::Running, now)), "m-1", &restart, &bounds());
        assert_eq!(plan, ResizePlan::Change { size: bigger, running: true });
        // A stopped one is never started by it.
        let plan = plan_resize(Some(&lima_says(Machine::Stopped, now)), "m-1", &restart, &bounds());
        assert_eq!(plan, ResizePlan::Change { size: bigger, running: false });
        // Its row tells the form the machine runs, even when the start failed.
        let failed = Phase::Failed("Möbius didn't start in time.".into());
        let shown = view(&item(), Some(&failed), Some(&Machine::Running), Some(now));
        assert_eq!((shown.status, shown.running), ("failed", true));
        assert!(!view(&item(), None, Some(&Machine::Stopped), Some(now)).running);
    }

    #[test]
    fn a_resize_that_changes_nothing_keeps_how_the_last_attempt_ended() {
        let now = Size { cpus: 4, memory_gib: 6, disk_gib: 64 };
        // Asked for the present size, or for a smaller disk, held back to it.
        let same = ResizeRequest { size: Size { disk_gib: 32, ..now }, from: now, restart: false };
        assert_eq!(plan_resize(Some(&lima_says(Machine::Running, now)), "m-1", &same, &bounds()), ResizePlan::Keep);

        // A start whose Möbius didn't answer keeps its reason, and its Start.
        let hosting = Hosting::with(None);
        let timed_out = Phase::Failed("Möbius didn't start in time.".into());
        hosting.phases().insert("a".into(), timed_out.clone());
        let before = hosting.begin_from("a", "resizing", "Checking its size…").unwrap();
        assert!(hosting.begin_from("a", "resizing", "Checking its size…").is_none());
        hosting.end_unchanged("a", before.clone(), None);
        assert_eq!(hosting.phases().get("a"), Some(&timed_out));
        // Otherwise the row says why, or stays as it was.
        let before = hosting.begin_from("b", "resizing", "Checking its size…").unwrap();
        hosting.end_unchanged("b", before, Some("Its size wasn't changed.".into()));
        assert_eq!(hosting.phases().get("b"), Some(&Phase::Notice("Its size wasn't changed.".into())));
        let before = hosting.begin_from("c", "resizing", "Checking its size…").unwrap();
        hosting.end_unchanged("c", before, None);
        assert_eq!(hosting.phases().get("c"), None);
    }

    #[test]
    fn a_refused_resize_is_said_beside_a_failed_start() {
        let hosting = Hosting::with(None);
        let timed_out = "Möbius didn't start in time.";
        hosting.phases().insert("a".into(), Phase::Failed(timed_out.into()));
        // The fresh list failed, or the size moved: both are said, and the
        // row still reads "Didn't work" with its Start.
        let before = hosting.begin_from("a", "resizing", "Checking its size…").unwrap();
        hosting.end_unchanged("a", before, Some("Its size wasn't changed: Lima didn't say how big it is now.".into()));
        let shown = view(&item(), hosting.phases().get("a"), Some(&Machine::Running), None);
        assert_eq!(shown.status, "failed");
        assert_eq!(
            shown.detail.as_deref(),
            Some("Möbius didn't start in time. Its size wasn't changed: Lima didn't say how big it is now.")
        );
        // The next refusal replaces that notice; the failure stays once.
        let before = hosting.begin_from("a", "resizing", "Checking its size…").unwrap();
        hosting.end_unchanged("a", before, Some("Open Resize again.".into()));
        let shown = view(&item(), hosting.phases().get("a"), Some(&Machine::Running), None);
        assert_eq!(shown.detail.as_deref(), Some("Möbius didn't start in time. Open Resize again."));
        // A Resize with nothing to change keeps both as they are.
        let kept = hosting.phases().get("a").cloned();
        let before = hosting.begin_from("a", "resizing", "Checking its size…").unwrap();
        hosting.end_unchanged("a", before, None);
        assert_eq!(hosting.phases().get("a").cloned(), kept);
        // A new attempt (Start) begins over it as over any failure.
        assert!(hosting.begin("a", "starting", "Starting…"));
    }

    #[test]
    fn a_workspace_whose_machine_is_gone_can_still_be_seen() {
        let shown = view(&item(), None, None, None);
        assert_eq!(shown.status, "failed");
        assert_eq!(shown.url, "http://127.0.0.1:41234/");
    }

    #[test]
    fn only_one_thing_at_a_time_happens_to_a_workspace() {
        let hosting = Hosting::with(None);
        assert!(hosting.begin("a", "starting", "Starting…"));
        assert!(!hosting.begin("a", "stopping", "Stopping…"));
        assert!(hosting.begin("b", "stopping", "Stopping…"));
        hosting.end("a", Err("broke".into()));
        // A failed attempt doesn't block a retry.
        assert!(hosting.begin("a", "starting", "Starting…"));
    }

    #[test]
    fn stop_cancels_an_open_promised_before_it() {
        let hosting = Hosting::with(None);
        let before = hosting.ticket("a");
        let other = hosting.ticket("b");
        hosting.cancel_opens("a");
        assert!(hosting.hold(&before).is_none());
        // Other workspaces, and opens promised afterwards, aren't affected.
        assert!(hosting.hold(&other).is_some());
        let after = hosting.ticket("a");
        assert!(hosting.hold(&after).is_some());
    }

    #[test]
    fn stop_waits_while_an_open_puts_its_view_in_place() {
        let hosting = std::sync::Arc::new(Hosting::with(None));
        let ticket = hosting.ticket("a");
        let held = hosting.hold(&ticket).unwrap();
        let stopping = {
            let hosting = hosting.clone();
            std::thread::spawn(move || hosting.cancel_opens("a"))
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!stopping.is_finished());
        // A click's ticket is still given meanwhile (on the main thread).
        assert_eq!(hosting.ticket("a").stops, 0);
        drop(held);
        stopping.join().unwrap();
        assert!(hosting.hold(&ticket).is_none());
    }

    /// Hosting on WSL, whose wsl.exe is never run by the test.
    fn on_wsl() -> Hosting {
        Hosting::with(Some(Engine::Wsl(wsl::Wsl::new("wsl.exe".into(), "machines".into(), "cache".into()))))
    }

    /// Asks as `ask_to_start` does, the look at the machines having ended as `looked`.
    fn asks<'a>(hosting: &'a Hosting, id: Option<&str>, name: &str, looked: Result<(), String>) -> Admission<'a> {
        let workspaces = ["a", "b"].map(|id| LocalWorkspace {
            id: id.into(),
            name: id.to_uppercase(),
            machine: format!("m-{id}"),
            ..item()
        });
        tauri::async_runtime::block_on(hosting.ask_to_start(id, name, async { looked }, || workspaces.to_vec()))
    }

    #[test]
    fn a_start_not_yet_running_keeps_every_other_one_out_on_wsl() {
        let hosting = on_wsl();
        // A starts: WSL's list doesn't have it running until its setup is done.
        let Admission::Go(slot) = asks(&hosting, Some("a"), "A", Ok(())) else { panic!("A may start") };
        for new_or_b in [None, Some("b")] {
            let Admission::No(reason) = asks(&hosting, new_or_b, "B", Ok(())) else { panic!("two at once") };
            assert!(reason.starts_with("“A” is still starting"), "{reason}");
        }
        // Pressed twice, it's one start.
        assert!(matches!(asks(&hosting, Some("a"), "A", Ok(())), Admission::Already));
        // Once it runs, it's what has to be stopped first.
        hosting.machines().keep_change("m-a", Machine::Running);
        drop(slot);
        let Admission::No(reason) = asks(&hosting, Some("b"), "B", Ok(())) else { panic!("two at once") };
        assert!(reason.starts_with("Stop “A” first"), "{reason}");
        // A No keeps no slot: with A stopped, B may start.
        hosting.machines().keep_change("m-a", Machine::Stopped);
        assert!(matches!(asks(&hosting, Some("b"), "B", Ok(())), Admission::Go(Some(_))));
    }

    #[test]
    fn a_workspace_being_created_keeps_every_start_out_on_wsl() {
        let hosting = on_wsl();
        let Admission::Go(Some(slot)) = asks(&hosting, None, "New", Ok(())) else { panic!("it may be created") };
        assert!(matches!(asks(&hosting, Some("a"), "A", Ok(())), Admission::No(_)));
        slot.is_for("n");
        assert!(matches!(asks(&hosting, Some("a"), "A", Ok(())), Admission::No(_)));
        assert!(matches!(asks(&hosting, Some("n"), "New", Ok(())), Admission::Already));
        // It failed: the next one may start.
        drop(slot);
        assert!(matches!(asks(&hosting, Some("a"), "A", Ok(())), Admission::Go(Some(_))));
    }

    #[cfg(unix)]
    #[test]
    fn a_workspace_last_seen_running_isnt_started_while_wsl_cant_say_what_runs() {
        let _running = lima::tests::running_scripts();
        let a = LocalWorkspace { id: "a".into(), name: "A".into(), machine: "m-a".into(), ..item() };
        // What a Start of A finds, its look at the machines being wsl.exe's own answer.
        let start = |hosting: &Hosting| {
            let slot = hosting.take_slot(Some("a"), "A");
            let look = hosting.machines().look();
            let looked = hosting.engine.as_ref().unwrap().machines().map(|listing| {
                hosting.machines().keep_list(look, listing);
            });
            let admission = hosting.admit_start(Some("a"), slot, looked, std::slice::from_ref(&a));
            hosting.start_from(&a, admission).map(|start| start.map(|(from, slot)| (from, slot.is_some())))
        };
        // A was running; it has stopped since, and the list fails: nothing is
        // done with it, and the next workspace can ask.
        let failing = Hosting::with(Some(Engine::Wsl(wsl::tests::stand_in("start-list-fails", "exit 255"))));
        failing.machines().keep_change("m-a", Machine::Running);
        assert!(start(&failing).unwrap_err().contains("WSL couldn't list its machines."));
        assert_eq!(failing.machines().get("m-a"), Some(Machine::Running));
        assert!(failing.starting().is_none());
        // The list says it stopped: a whole start. That it runs: only Möbius in
        // it. Both keep the slot.
        let stopped = r#"case "$*" in *--running*) ;; *) echo Mobius-m-a ;; esac"#;
        for (name, says, from) in
            [("start-stopped", stopped, StartFrom::Stopped), ("start-running", "echo Mobius-m-a", StartFrom::Running)]
        {
            let hosting = Hosting::with(Some(Engine::Wsl(wsl::tests::stand_in(name, says))));
            hosting.machines().keep_change("m-a", Machine::Running);
            assert_eq!(start(&hosting), Ok(Some((from, true))));
        }
    }

    #[cfg(unix)]
    #[test]
    fn stop_sends_nothing_into_a_wsl_machine_that_may_have_stopped() {
        let _running = lima::tests::running_scripts();
        let progress = Progress::begin(&item(), "stopping");
        // The row said Running, but the machine has stopped: any command in it
        // would start it.
        let wsl = wsl::tests::stand_in("stop-stale", r#"echo "$*" >> "$here/calls""#);
        let calls = wsl::tests::calls(&wsl);
        assert_eq!(stop_machine(&Engine::Wsl(wsl), "m-1", &progress, || panic!("only one step")), Ok(()));
        assert_eq!(std::fs::read_to_string(calls).unwrap(), "--terminate Mobius-m-1\n");
        // On a Mac, where it can't, Möbius is stopped first.
        let mut steps = 0;
        let lima =
            lima::tests::stand_in("stop-mac", r#"case "$*" in *"docker stop mobius"*|stop*) ;; *) exit 1 ;; esac"#);
        assert_eq!(stop_machine(&Engine::Lima(lima), "m-1", &progress, || steps += 1), Ok(()));
        assert_eq!(steps, 1);
    }

    #[test]
    fn only_a_wsl_machine_that_was_never_finished_has_to_be_before_it_starts() {
        let wsl = on_wsl().engine.unwrap();
        assert!(wsl.unfinished(0));
        assert!(!wsl.unfinished(machine::SETUP));
        // On a Mac 0 is a machine of an older version, which starts as it is.
        let mac = Engine::Lima(lima::Lima::new("limactl".into(), "home".into(), Vm::Apple));
        assert!(!mac.unfinished(0));
    }

    #[test]
    fn nothing_starts_on_wsl_while_what_runs_cant_be_told() {
        let hosting = on_wsl();
        let failed = Err("WSL couldn't list its machines.".into());
        let Admission::No(reason) = asks(&hosting, Some("a"), "A", failed) else { panic!("not knowing what runs") };
        assert!(reason.contains("WSL couldn't list its machines."));
        // Several may run on a Mac, and a failed look never held a start back there.
        let mac = Hosting::with(None);
        assert!(matches!(asks(&mac, Some("a"), "A", Err("no".into())), Admission::Go(None)));
        assert!(matches!(asks(&mac, Some("b"), "B", Ok(())), Admission::Go(None)));
    }

    #[test]
    fn a_read_held_until_after_stop_never_starts_the_machine_again() {
        let hosting = Hosting::with(None);
        hosting.machines().keep_change("m-a", Machine::Running);
        // A refresh heard "no owner yet" from the running workspace, and Stop
        // begins before its read of the setup code does.
        assert!(hosting.begin("a", "stopping", "Stopping…"));
        hosting.wait_for_reads("a");
        assert_eq!(hosting.read_inside("a", "m-a", || panic!("read while stopping")), None::<()>);
        // Stop has returned: still not, whatever the refresh saw before.
        hosting.machines().keep_change("m-a", Machine::Stopped);
        hosting.end("a", Ok(()));
        assert_eq!(hosting.read_inside("a", "m-a", || panic!("read after Stop")), None::<()>);
        // Started again, it's read as before; a Stop that failed leaves it running.
        hosting.machines().keep_change("m-a", Machine::Running);
        assert_eq!(hosting.read_inside("a", "m-a", || "code"), Some("code"));
        hosting.end("a", Err("WSL didn't answer.".into()));
        assert_eq!(hosting.read_inside("a", "m-a", || "code"), Some("code"));
    }

    /// Two workspaces on WSL, A last seen running. The stand-in says A runs
    /// only once a command in it started it, after `first`.
    #[cfg(unix)]
    fn a_was_running(name: &str, first: &str) -> (Arc<Hosting>, PathBuf, [LocalWorkspace; 2]) {
        let wsl = wsl::tests::stand_in(
            name,
            &r#"echo "$*" >> "$here/calls"
case "$*" in
  *--running*) cat "$here/running" 2>/dev/null || true ;;
  *--list*) printf 'Mobius-m-a\nMobius-m-b\n' ;;
  *) cat > /dev/null; FIRST echo Mobius-m-a > "$here/running" ;;
esac"#
                .replace("FIRST", first),
        );
        let calls = wsl::tests::calls(&wsl);
        let hosting = Arc::new(Hosting::with(Some(Engine::Wsl(wsl))));
        hosting.machines().keep_change("m-a", Machine::Running);
        let workspaces = [("a", "A"), ("b", "B")].map(|(id, name)| LocalWorkspace {
            id: id.into(),
            name: name.into(),
            machine: format!("m-{id}"),
            ..item()
        });
        (hosting, calls, workspaces)
    }

    /// A Start of B, its look at the machines being wsl.exe's own answer.
    #[cfg(unix)]
    fn starts_b<'a>(hosting: &'a Hosting, workspaces: &[LocalWorkspace]) -> Admission<'a> {
        let look = async {
            let look = hosting.machines().look();
            let listing = hosting.engine.as_ref().unwrap().machines()?;
            hosting.machines().keep_list(look, listing);
            Ok(())
        };
        tauri::async_runtime::block_on(hosting.ask_to_start(Some("b"), "B", look, || workspaces.to_vec()))
    }

    #[cfg(unix)]
    #[test]
    fn a_start_waits_for_an_open_that_may_start_its_own_workspace_on_wsl() {
        let _running = lima::tests::running_scripts();
        let (hosting, calls, workspaces) = a_was_running("open-paused", "");
        // Open of A saw it running and is about to sign in, when A stops
        // outside the app and Start is pressed on B.
        let (inside, is_inside) = std::sync::mpsc::channel();
        let (go_on, goes_on) = std::sync::mpsc::channel::<()>();
        let opening = {
            let hosting = hosting.clone();
            std::thread::spawn(move || {
                hosting.read_inside("a", "m-a", || {
                    inside.send(()).unwrap();
                    goes_on.recv().unwrap();
                    mint_pass(hosting.engine.as_ref().unwrap(), "m-a", Duration::from_secs(10), false)
                })
            })
        };
        is_inside.recv().unwrap();
        let starting = {
            let hosting = hosting.clone();
            std::thread::spawn(move || match starts_b(&hosting, &workspaces) {
                Admission::No(reason) => reason,
                _ => panic!("two at once"),
            })
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(!calls.exists(), "B looked at what runs before A's command: {:?}", std::fs::read_to_string(&calls));
        go_on.send(()).unwrap();
        // The command started A: B sees it, and is refused.
        let reason = starting.join().unwrap();
        assert!(reason.starts_with("Stop “A” first"), "{reason}");
        assert!(opening.join().unwrap().is_some());
        assert!(hosting.starting().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn an_open_never_starts_its_own_workspace_once_another_may_start_on_wsl() {
        let _running = lima::tests::running_scripts();
        let (hosting, calls, workspaces) = a_was_running("open-after", "");
        let Admission::Go(Some(slot)) = starts_b(&hosting, &workspaces) else { panic!("A has stopped") };
        // B isn't running yet, and even an older look that still has A running
        // lets nothing into A.
        for seen in [Machine::Stopped, Machine::Running] {
            assert_eq!(hosting.machines().get("m-a"), Some(seen));
            assert_eq!(hosting.read_inside("a", "m-a", || panic!("read during B's start")), None::<()>);
            hosting.machines().keep_change("m-a", Machine::Running);
        }
        assert!(!std::fs::read_to_string(calls).unwrap().contains("--exec"));
        // B's own reads go on during its start, which ends with one.
        hosting.machines().keep_change("m-b", Machine::Running);
        assert_eq!(hosting.read_inside("b", "m-b", || "code"), Some("code"));
        drop(slot);
    }

    #[cfg(unix)]
    #[test]
    fn an_open_given_up_on_keeps_other_starts_out_until_wsl_is_done_with_it() {
        let _running = lima::tests::running_scripts();
        // A is stopping as its sign-in is asked for: WSL waits for that, lists
        // it as stopped meanwhile, and then starts it.
        let (hosting, calls, workspaces) = a_was_running(
            "open-given-up",
            r#"for _ in $(seq 200); do [ -e "$here/settle" ] && break; sleep 0.05; done; "#,
        );
        let mint = || mint_pass(hosting.engine.as_ref().unwrap(), "m-a", Duration::from_millis(300), false);
        assert_eq!(hosting.read_inside("a", "m-a", mint), Some(None));
        // A fresh list doesn't have A, but B isn't let start.
        let Admission::No(reason) = starts_b(&hosting, &workspaces) else { panic!("WSL may still start A") };
        assert!(reason.starts_with("WSL hasn't finished with “A” yet"), "{reason}");
        assert_eq!(hosting.machines().get("m-a"), Some(Machine::Stopped));
        assert!(hosting.starting().is_none());
        // Nor once the app was closed and opened again, still before WSL is
        // done. (A last seen running only so that this doesn't wait for it.)
        let Some(Engine::Wsl(wsl)) = &hosting.engine else { unreachable!() };
        let hosting = Hosting::with(Some(Engine::Wsl(wsl::tests::reopened(wsl))));
        hosting.machines().keep_change("m-a", Machine::Running);
        let Admission::No(reason) = starts_b(&hosting, &workspaces) else { panic!("WSL may still start A") };
        assert!(reason.starts_with("WSL hasn't finished with “A” yet"), "{reason}");
        // WSL goes on and starts A: a Start of B waits for that, and sees it.
        std::fs::write(calls.with_file_name("settle"), "").unwrap();
        let Admission::No(reason) = starts_b(&hosting, &workspaces) else { panic!("two at once") };
        assert!(reason.starts_with("Stop “A” first"), "{reason}");
        // With A stopped, B may start.
        std::fs::remove_file(calls.with_file_name("running")).unwrap();
        assert!(matches!(starts_b(&hosting, &workspaces), Admission::Go(Some(_))));
    }

    #[test]
    fn stop_waits_for_a_read_already_inside_its_own_machine_only() {
        let hosting = Arc::new(Hosting::with(None));
        hosting.machines().keep_change("m-a", Machine::Running);
        let (inside, is_inside) = std::sync::mpsc::channel();
        let (finish, finished) = std::sync::mpsc::channel::<()>();
        let reader = {
            let hosting = hosting.clone();
            std::thread::spawn(move || {
                hosting.read_inside("a", "m-a", || {
                    inside.send(()).unwrap();
                    finished.recv().unwrap();
                })
            })
        };
        is_inside.recv().unwrap();
        assert!(hosting.begin("a", "stopping", "Stopping…"));
        let stopping = {
            let hosting = hosting.clone();
            std::thread::spawn(move || hosting.wait_for_reads("a"))
        };
        // Another workspace's Stop isn't held up.
        hosting.wait_for_reads("b");
        std::thread::sleep(Duration::from_millis(50));
        assert!(!stopping.is_finished());
        finish.send(()).unwrap();
        stopping.join().unwrap();
        assert_eq!(reader.join().unwrap(), Some(()));
    }

    #[cfg(unix)]
    #[test]
    fn a_stalled_sign_in_pass_is_given_up_on_so_the_window_asks_to_sign_in() {
        let _running = lima::tests::running_scripts();
        let lima = Engine::Lima(lima::tests::stand_in("mint-hangs", "sleep 30 &\nwait"));
        let began = std::time::Instant::now();
        assert_eq!(mint_pass(&lima, "m-1", Duration::from_secs(1), false), None);
        assert!(began.elapsed() < Duration::from_secs(5), "took {:?}", began.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn a_sign_in_pass_is_minted_as_the_servers_own_user() {
        let _running = lima::tests::running_scripts();
        // limactl shell --workdir / m-1 sudo docker exec --user mobius mobius sh -c MINT
        let as_mobius = r#"[ "$6 $7 $8 $9 ${10} ${11} ${12}" = "docker exec --user mobius mobius sh -c" ] || exit 1"#;
        let lima = Engine::Lima(lima::tests::stand_in("mint-user", &format!("{as_mobius}\necho ' pass-1 '")));
        assert_eq!(mint_pass(&lima, "m-1", Duration::from_secs(10), false).as_deref(), Some("pass-1"));
        // Anything but one opaque word is no pass.
        let lima = Engine::Lima(lima::tests::stand_in("mint-words", "echo 'no owner yet'"));
        assert_eq!(mint_pass(&lima, "m-1", Duration::from_secs(10), false), None);
        let lima = Engine::Lima(lima::tests::stand_in("mint-fails", "echo 'level=fatal msg=\"exit 2\"' >&2\nexit 2"));
        assert_eq!(mint_pass(&lima, "m-1", Duration::from_secs(10), false), None);
    }

    #[cfg(unix)]
    #[test]
    fn create_mints_with_create_but_opening_never_does() {
        let _running = lima::tests::running_scripts();
        // Create passes --create, so the backend may bootstrap the owner; the
        // argument reaches the module (after the whole MINT script's own args).
        let wants_create = r#"case " $* " in *" --create "*) echo ' pass-create ' ;; *) exit 1 ;; esac"#;
        let lima = Engine::Lima(lima::tests::stand_in("mint-create", wants_create));
        assert_eq!(mint_pass(&lima, "m-1", Duration::from_secs(10), true).as_deref(), Some("pass-create"));
        assert_eq!(mint_pass(&lima, "m-1", Duration::from_secs(10), false), None);
        // Ordinary open never passes --create, so an unconfigured machine keeps
        // its setup code; a backend that refuses without --create mints nothing.
        let refuses_without_create = r#"case " $* " in *" --create "*) exit 1 ;; *) echo ' pass-open ' ;; esac"#;
        let lima = Engine::Lima(lima::tests::stand_in("mint-open", refuses_without_create));
        assert_eq!(mint_pass(&lima, "m-1", Duration::from_secs(10), false).as_deref(), Some("pass-open"));
        assert_eq!(mint_pass(&lima, "m-1", Duration::from_secs(10), true), None);
    }

    #[test]
    fn recovery_open_tries_to_mint_when_the_owner_status_cant_be_read() {
        let pass = || Some("pass-1".to_string());
        // Möbius says no owner yet: its setup code is shown, nothing is minted.
        assert_eq!(decide_sign_in(Some(true), None), SignIn::Ask);
        // Owner present: a minted pass signs in; a mint that failed falls to the
        // window's sign-in (a browser password, or a retry).
        assert_eq!(decide_sign_in(Some(false), pass()), SignIn::With("pass-1".into()));
        assert_eq!(decide_sign_in(Some(false), None), SignIn::Ask);
        // Status couldn't be read: an ordinary mint is still tried (it signs in an
        // existing owner and creates none). A pass recovers the sign-in; no pass
        // keeps the launcher, never a password page the owner never set.
        assert_eq!(decide_sign_in(None, pass()), SignIn::With("pass-1".into()));
        assert_eq!(decide_sign_in(None, None), SignIn::KeepLauncher);
    }

    #[cfg(unix)]
    #[test]
    fn a_sign_in_pass_is_minted_by_the_backend_mobius_chose_when_it_started() {
        let _running = lima::tests::running_scripts();
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("mobius-mint-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // python3 says where it ran; timeout just runs what it bounds.
        for (name, body) in [("python3", "pwd"), ("timeout", "shift\nexec \"$@\"")] {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let backend = |name: &str| {
            let dir = root.join(name).join("backend");
            std::fs::create_dir_all(dir.join("app")).unwrap();
            std::fs::write(dir.join("app/desktop_sign_in.py"), "").unwrap();
            dir.to_string_lossy().into_owned()
        };
        let (platform, baked) = (backend("platform"), backend("baked"));
        let source = root.join("serving-source");
        let script = MINT
            .replace("/tmp/serving-source", &source.to_string_lossy())
            .replace("/data/platform/backend", &platform)
            .replace("/app/platform-baked/backend", &baked);
        let mint = || {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &script])
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .output()
                .unwrap();
            (out.status.code(), String::from_utf8_lossy(&out.stdout).trim().to_string())
        };

        // Nothing recorded yet: no pass.
        assert_eq!(mint(), (Some(3), String::new()));
        // Möbius refused the platform copy and serves the baked one: a
        // platform copy that has the module isn't used.
        std::fs::write(&source, "baked\n").unwrap();
        assert_eq!(mint(), (Some(0), baked.clone()));
        std::fs::write(&source, "platform\n").unwrap();
        assert_eq!(mint(), (Some(0), platform.clone()));
        // The served backend can't mint: no pass, rather than another copy's.
        std::fs::remove_file(format!("{platform}/app/desktop_sign_in.py")).unwrap();
        assert_eq!(mint(), (Some(3), String::new()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_workspace_opens_by_itself_only_once_it_has_its_owner() {
        let hosting = Hosting::with(None);
        // Not asked yet, Möbius didn't answer, or its code is shown.
        assert!(!hosting.opens_when_ready("a"));
        hosting.setup().insert("a".into(), Setup::Unknown);
        assert!(!hosting.opens_when_ready("a"));
        hosting.setup().insert("a".into(), Setup::Code("ABCD-EF23-GHJK-4567".into()));
        assert!(!hosting.opens_when_ready("a"));
        hosting.setup().insert("a".into(), Setup::Done);
        assert!(hosting.opens_when_ready("a"));
        assert!(!hosting.opens_when_ready("b"));
    }

    #[test]
    fn an_owner_is_known_only_from_mobiuss_own_answer() {
        let code = || Some("ABCD-EF23-GHJK-4567".to_string());
        // No answer, or the code couldn't be read: unknown, not "has its owner".
        assert_eq!(Setup::next(None, None, None), Setup::Unknown);
        assert_eq!(Setup::next(None, Some(true), None), Setup::Unknown);
        assert_eq!(Setup::next(None, Some(true), code()), Setup::Code(code().unwrap()));
        assert_eq!(Setup::next(Some(&Setup::Unknown), Some(false), None), Setup::Done);
        // A code once read stays until Möbius says it has its owner.
        let shown = Setup::Code(code().unwrap());
        assert_eq!(Setup::next(Some(&shown), None, None), shown);
        assert_eq!(Setup::next(Some(&shown), Some(false), None), Setup::Done);
        // Möbius keeps its owner: a later timeout doesn't hide that.
        assert_eq!(Setup::next(Some(&Setup::Done), None, None), Setup::Done);
        // The code is read only while it's needed and missing.
        assert!(Setup::needs_code(None, Some(true)));
        assert!(Setup::needs_code(Some(&Setup::Unknown), Some(true)));
        assert!(!Setup::needs_code(Some(&shown), Some(true)));
        assert!(!Setup::needs_code(None, None));
    }

    #[test]
    fn readiness_says_what_mobius_answered() {
        assert_eq!(readiness(&Ok(reqwest::StatusCode::OK)), "Möbius answers");
        assert_eq!(
            readiness(&Ok(reqwest::StatusCode::SERVICE_UNAVAILABLE)),
            "Möbius answers 503 Service Unavailable, not ready yet"
        );
    }

    #[test]
    fn only_a_code_shaped_like_mobiuss_is_shown() {
        assert_eq!(setup_code("ABCD-EF23-GHJK-4567\n").as_deref(), Some("ABCD-EF23-GHJK-4567"));
        assert_eq!(setup_code(""), None);
        assert_eq!(setup_code("cat: /data/setup-code: No such file or directory"), None);
        assert_eq!(setup_code("abcd-ef23-ghjk-4567"), None);
        assert_eq!(setup_code("ABCD-EF23-GHJK"), None);
    }

    #[test]
    fn a_look_at_lima_from_before_stop_doesnt_bring_it_back() {
        let mut inventory = Inventory::default();
        let listing =
            |machine| Listing { machines: HashMap::from([("m-1".to_string(), machine)]), ..Default::default() };
        let running = listing(Machine::Running);
        let first = inventory.look();
        assert!(inventory.keep_list(first, running.clone()));

        // A refresh (the window got focus) begins, then Stop finishes.
        let before_stop = inventory.look();
        inventory.keep_change("m-1", Machine::Stopped);
        // Stop's own refresh fails: nothing is kept, Stopped stays.
        let _failed = inventory.look();
        assert_eq!(inventory.get("m-1"), Some(Machine::Stopped));
        // The earlier refresh then succeeds, late: it's dropped.
        assert!(!inventory.keep_list(before_stop, running.clone()));
        assert_eq!(inventory.get("m-1"), Some(Machine::Stopped));

        // A look begun after Stop counts.
        let stopped = listing(Machine::Stopped);
        let after = inventory.look();
        let later = inventory.look();
        assert!(inventory.keep_list(later, stopped));
        // Two looks finishing out of order: the older one doesn't win either.
        assert!(!inventory.keep_list(after, running));
        assert_eq!(inventory.get("m-1"), Some(Machine::Stopped));
    }

    #[test]
    fn open_follows_what_stop_kept_not_the_rows_on_screen() {
        let hosting = Hosting::with(None);
        hosting.machines().keep_change("m-a", Machine::Running);
        assert_eq!(hosting.admit_open("a", "m-a"), Some(true));
        // While Stop is under way, a click opens nothing.
        assert!(hosting.begin("a", "stopping", "Stopping…"));
        assert_eq!(hosting.admit_open("a", "m-a"), None);
        // Once it's done, Open starts the machine again instead of showing it stopped.
        hosting.machines().keep_change("m-a", Machine::Stopped);
        hosting.end("a", Ok(()));
        assert_eq!(hosting.admit_open("a", "m-a"), Some(false));
    }

    #[test]
    fn a_late_code_read_doesnt_undo_a_newer_owner() {
        let hosting = Hosting::with(None);
        let code = || Some("ABCD-EF23-GHJK-4567".to_string());
        // A check sees no owner yet and starts reading the code…
        assert!(Setup::needs_code(hosting.setup().get("a"), Some(true)));
        // …meanwhile another check hears the owner now exists…
        hosting.settle_setup("a", Some(false), None, || true);
        // …then the first one finishes, with the code or without it.
        hosting.settle_setup("a", Some(true), code(), || true);
        assert_eq!(hosting.setup().get("a"), Some(&Setup::Done));
        hosting.settle_setup("a", Some(true), None, || true);
        assert_eq!(hosting.setup().get("a"), Some(&Setup::Done));
        assert!(hosting.opens_when_ready("a"));

        // A code another check already read is kept, not reset to unknown.
        hosting.settle_setup("b", Some(true), code(), || true);
        hosting.settle_setup("b", None, None, || true);
        assert_eq!(hosting.setup().get("b"), Some(&Setup::Code(code().unwrap())));

        // A check that ends after Delete keeps nothing.
        hosting.settle_setup("c", Some(true), code(), || false);
        assert_eq!(hosting.setup().get("c"), None);
    }

    #[test]
    fn hosting_needs_macos_13() {
        assert_eq!(major_version("13.6.1\n"), Some(13));
        assert_eq!(major_version("26.1"), Some(26));
        assert!(major_version("12.7.6").unwrap() < MACOS_MIN);
        assert_eq!(major_version(""), None);
    }

    #[test]
    fn a_name_is_one_short_line() {
        assert_eq!(clean_name("  Home\n office  "), "Home office");
        assert_eq!(clean_name("   "), if cfg!(target_os = "macos") { "My Mac" } else { "My PC" });
        assert_eq!(clean_name(&"x".repeat(200)).chars().count(), NAME_MAX);
    }

    #[test]
    fn ids_are_short_and_differ() {
        let (a, b) = (new_id(), new_id());
        assert_eq!(a.len(), 8);
        assert_ne!(a, b);
    }
}
