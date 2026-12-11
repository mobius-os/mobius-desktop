//! Workspaces hosted on this computer.
//!
//! Each one is Möbius running in its own private Linux machine (machine.rs,
//! mobius-host.yaml), which Lima runs with the Mac's own virtualization
//! (lima.rs). The app remembers which workspaces are its own
//! (`localWorkspaces` in settings.json); Lima knows whether each machine is
//! running. Machines keep running when the app quits, like a cloud workspace.
//!
//! For now a local workspace is reachable on this computer only, at
//! http://127.0.0.1:<port>, and signs people in itself (the first visit
//! creates its owner). Reaching it from a phone comes with its mobius.you
//! address.

pub mod lima;
pub mod machine;

use std::{collections::HashMap, path::PathBuf, sync::Mutex, time::Duration};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::app::{self, desktop};
use lima::{Lima, Machine};
use machine::Size;

const REGISTRY: &str = "localWorkspaces";
/// The first start downloads Möbius, which can take long on a slow connection.
const FIRST_READY_WITHIN: Duration = Duration::from_secs(60 * 60);
const READY_WITHIN: Duration = Duration::from_secs(10 * 60);
const NAME_MAX: usize = 60;

/// A workspace this computer hosts, as remembered between launches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalWorkspace {
    pub id: String,
    pub name: String,
    /// Lima's name for its machine.
    pub machine: String,
    pub port: u16,
    pub size: Size,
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
    /// "creating" | "starting" | "running" | "stopping" | "stopped" | "deleting" | "failed"
    pub status: &'static str,
    pub detail: Option<String>,
}

/// Something under way for one workspace, or how its last attempt failed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Busy { status: &'static str, detail: String },
    Failed(String),
}

pub struct Hosting {
    /// None where the app can't host workspaces (see `hosting_lima`).
    lima: Option<Lima>,
    phases: Mutex<HashMap<String, Phase>>,
    machines: Mutex<HashMap<String, Machine>>,
}

impl Hosting {
    pub fn new(app: &AppHandle) -> Self {
        Self { lima: hosting_lima(app), phases: Mutex::default(), machines: Mutex::default() }
    }

    pub fn available(&self) -> bool {
        self.lima.is_some()
    }

    fn phases(&self) -> std::sync::MutexGuard<'_, HashMap<String, Phase>> {
        self.phases.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn machines(&self) -> std::sync::MutexGuard<'_, HashMap<String, Machine>> {
        self.machines.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Marks `id` busy unless something is already under way for it.
    fn begin(&self, id: &str, status: &'static str, detail: &str) -> bool {
        let mut phases = self.phases();
        if matches!(phases.get(id), Some(Phase::Busy { .. })) {
            return false;
        }
        phases.insert(id.to_string(), Phase::Busy { status, detail: detail.to_string() });
        true
    }

    fn step(&self, id: &str, status: &'static str, detail: &str) {
        self.phases().insert(id.to_string(), Phase::Busy { status, detail: detail.to_string() });
    }

    fn end(&self, id: &str, result: Result<(), String>) {
        let mut phases = self.phases();
        match result {
            Ok(()) => phases.remove(id),
            Err(reason) => phases.insert(id.to_string(), Phase::Failed(reason)),
        };
    }
}

/// Apple silicon Macs, with the app's own Lima. Development builds can point
/// MOBIUS_LIMACTL at another limactl.
fn hosting_lima(app: &AppHandle) -> Option<Lima> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return None;
    }
    let bundled = app.path().resource_dir().ok().map(|dir| dir.join("lima/bin/limactl"));
    let limactl = if cfg!(debug_assertions) {
        std::env::var_os("MOBIUS_LIMACTL").map(PathBuf::from).or(bundled)
    } else {
        bundled
    }?;
    let home = app.path().home_dir().ok()?.join(".mobius-desktop/lima");
    limactl.is_file().then(|| Lima::new(limactl, home))
}

fn hosting(app: &AppHandle) -> tauri::State<'_, Hosting> {
    app.state::<Hosting>()
}

fn registry(app: &AppHandle) -> Vec<LocalWorkspace> {
    desktop(app).lock().store.get(REGISTRY).unwrap_or_default()
}

fn save_registry(app: &AppHandle, list: &[LocalWorkspace]) {
    desktop(app).lock().store.set(REGISTRY, Some(list));
}

fn find(app: &AppHandle, id: &str) -> Option<LocalWorkspace> {
    registry(app).into_iter().find(|item| item.id == id)
}

/// The start screen's rows, from what the app remembers and what Lima said last.
pub fn views(app: &AppHandle) -> Vec<LocalView> {
    let hosting = hosting(app);
    let phases = hosting.phases().clone();
    let machines = hosting.machines().clone();
    registry(app).into_iter().map(|item| view(&item, phases.get(&item.id), machines.get(&item.machine))).collect()
}

fn view(item: &LocalWorkspace, phase: Option<&Phase>, machine: Option<&Machine>) -> LocalView {
    let (status, detail) = match (phase, machine) {
        (Some(Phase::Busy { status, detail }), _) => (*status, Some(detail.clone())),
        (Some(Phase::Failed(reason)), _) => ("failed", Some(reason.clone())),
        (None, Some(Machine::Running)) => ("running", None),
        (None, Some(Machine::Stopped)) => ("stopped", None),
        (None, Some(Machine::Broken)) => ("failed", Some("Its Linux machine is damaged.".into())),
        (None, None) => ("failed", Some("Its Linux machine is missing.".into())),
    };
    LocalView { id: item.id.clone(), name: item.name.clone(), url: item.url(), status, detail }
}

/// The id of the workspace this computer hosts at `url`, if any.
pub fn id_for(app: &AppHandle, url: &str) -> Option<String> {
    let origin = origin_of(app, url)?;
    registry(app).into_iter().find(|item| machine::local_origin(item.port) == origin).map(|item| item.id)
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

async fn refresh(app: &AppHandle) {
    let Some(lima) = hosting(app).lima.clone() else { return };
    if let Ok(Ok(machines)) = tauri::async_runtime::spawn_blocking(move || lima.machines()).await {
        *hosting(app).machines() = machines;
        changed(app);
    }
}

async fn blocking(app: &AppHandle, call: impl FnOnce(&Lima) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    let lima = hosting(app).lima.clone().ok_or("This computer can't host workspaces.")?;
    tauri::async_runtime::spawn_blocking(move || call(&lima))
        .await
        .map_err(|_| "The app stopped while working on the workspace.".to_string())?
}

/// Waits until Möbius in the machine answers.
async fn wait_ready(port: u16, within: Duration) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|error| error.to_string())?;
    let url = format!("{}/api/ready", machine::local_origin(port));
    let deadline = std::time::Instant::now() + within;
    while std::time::Instant::now() < deadline {
        if client.get(&url).send().await.is_ok_and(|response| response.status().is_success()) {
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

/// Creates a workspace on this computer and opens it once Möbius answers.
pub fn spawn_create(app: &AppHandle, name: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { create(&app, name).await });
}

async fn create(app: &AppHandle, name: String) {
    if !hosting(app).available() {
        return;
    }
    let name = clean_name(&name);
    let mut list = registry(app);
    let taken: Vec<u16> = list.iter().map(|item| item.port).collect();
    let Some(port) = machine::free_port(&taken) else { return };
    let id = new_id();
    let size = Size::default_for(std::thread::available_parallelism().map_or(4, usize::from));
    let item = LocalWorkspace { id: id.clone(), name, machine: format!("m-{id}"), port, size };
    // Remembered first, so a workspace that fails halfway can still be seen and deleted.
    list.push(item.clone());
    save_registry(app, &list);
    hosting(app).begin(&id, "creating", "Preparing a private Linux machine…");
    changed(app);

    let definition = machine::definition(size, port);
    let machine_name = item.machine.clone();
    let mut result = blocking(app, move |lima| lima.create(&machine_name, &definition)).await;
    if result.is_ok() {
        hosting(app).step(&id, "creating", "Starting the machine and installing Docker…");
        changed(app);
        let machine_name = item.machine.clone();
        result = blocking(app, move |lima| lima.start(&machine_name)).await;
    }
    if result.is_ok() {
        hosting(app).step(&id, "creating", "Downloading Möbius. The first time takes several minutes…");
        changed(app);
        result = wait_ready(port, FIRST_READY_WITHIN).await;
    }
    let ready = result.is_ok();
    hosting(app).end(&id, result);
    refresh(app).await;
    if ready {
        app::spawn_open_workspace(app, item.url());
    }
}

/// "My Mac" when empty; at most NAME_MAX characters, on one line.
fn clean_name(name: &str) -> String {
    let one_line: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = one_line.chars().take(NAME_MAX).collect();
    if short.is_empty() {
        "My Mac".into()
    } else {
        short
    }
}

/// Starts a stopped workspace, then opens it if `open`.
pub fn spawn_start(app: &AppHandle, id: String, open: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { start(&app, &id, open).await });
}

async fn start(app: &AppHandle, id: &str, open: bool) {
    let Some(item) = find(app, id) else { return };
    // What Lima says now, not at the last look: a running machine isn't started again.
    refresh(app).await;
    let running = hosting(app).machines().get(&item.machine) == Some(&Machine::Running);
    if !hosting(app).begin(id, "starting", "Starting…") {
        return;
    }
    changed(app);
    let mut result = Ok(());
    if !running {
        let machine_name = item.machine.clone();
        result = blocking(app, move |lima| lima.start(&machine_name)).await;
    }
    if result.is_ok() {
        result = wait_ready(item.port, READY_WITHIN).await;
    }
    let ready = result.is_ok();
    hosting(app).end(id, result);
    refresh(app).await;
    if ready && open {
        app::spawn_open_workspace(app, item.url());
    }
}

/// Opens a local workspace, starting it first when it isn't running.
pub fn open(app: &AppHandle, id: &str) {
    let Some(item) = find(app, id) else { return };
    let running = hosting(app).machines().get(&item.machine) == Some(&Machine::Running);
    if running {
        app::spawn_open_workspace(app, item.url());
    } else {
        spawn_start(app, id.to_string(), true);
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
    close_if_open(app, &item);
    changed(app);
    let machine_name = item.machine.clone();
    let result = blocking(app, move |lima| lima.stop(&machine_name)).await;
    hosting(app).end(id, result);
    refresh(app).await;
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
    close_if_open(app, &item);
    changed(app);
    // What Lima says now: a machine missed by an older look would be left behind.
    refresh(app).await;
    let machine_name = item.machine.clone();
    let exists = hosting(app).machines().contains_key(&item.machine);
    let result = if exists { blocking(app, move |lima| lima.delete(&machine_name)).await } else { Ok(()) };
    if result.is_ok() {
        let list: Vec<LocalWorkspace> = registry(app).into_iter().filter(|other| other.id != id).collect();
        save_registry(app, &list);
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
            size: Size::default_for(8),
        }
    }

    #[test]
    fn work_under_way_shows_over_what_lima_last_said() {
        let busy = Phase::Busy { status: "stopping", detail: "Stopping…".into() };
        let shown = view(&item(), Some(&busy), Some(&Machine::Running));
        assert_eq!((shown.status, shown.detail.as_deref()), ("stopping", Some("Stopping…")));
    }

    #[test]
    fn a_failed_attempt_keeps_its_reason_until_the_next_one() {
        let failed = Phase::Failed("no space left".into());
        let shown = view(&item(), Some(&failed), Some(&Machine::Stopped));
        assert_eq!((shown.status, shown.detail.as_deref()), ("failed", Some("no space left")));
    }

    #[test]
    fn a_workspace_whose_machine_is_gone_can_still_be_seen() {
        let shown = view(&item(), None, None);
        assert_eq!(shown.status, "failed");
        assert_eq!(shown.url, "http://127.0.0.1:41234/");
    }

    #[test]
    fn only_one_thing_at_a_time_happens_to_a_workspace() {
        let hosting = Hosting { lima: None, phases: Mutex::default(), machines: Mutex::default() };
        assert!(hosting.begin("a", "starting", "Starting…"));
        assert!(!hosting.begin("a", "stopping", "Stopping…"));
        assert!(hosting.begin("b", "stopping", "Stopping…"));
        hosting.end("a", Err("broke".into()));
        // A failed attempt doesn't block a retry.
        assert!(hosting.begin("a", "starting", "Starting…"));
    }

    #[test]
    fn a_name_is_one_short_line() {
        assert_eq!(clean_name("  Home\n office  "), "Home office");
        assert_eq!(clean_name("   "), "My Mac");
        assert_eq!(clean_name(&"x".repeat(200)).chars().count(), NAME_MAX);
    }

    #[test]
    fn ids_are_short_and_differ() {
        let (a, b) = (new_id(), new_id());
        assert_eq!(a.len(), 8);
        assert_ne!(a, b);
    }
}
