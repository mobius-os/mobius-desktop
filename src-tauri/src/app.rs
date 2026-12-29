//! Möbius for the desktop: one window, one mobius.you account, every workspace.
//!
//! Like the phone app, it shows a start screen until you sign in (in a small
//! mobius.you window, or the Mac's own sign-in sheet; Google's sign-in
//! continues in your browser), then the list of your workspaces, and opens one
//! in the same window, over the list. The Workspace menu switches between
//! them. The last workspace opens again at the next launch.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex, MutexGuard,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tauri::{
    ipc::CapabilityBuilder,
    webview::{NewWindowResponse, PageLoadEvent, PermissionKind, PermissionResponse},
    window::Color,
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, Rect, Url, Webview, WebviewBuilder,
    WebviewUrl, WebviewWindowBuilder, Window, WindowEvent,
};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

use crate::{
    account::{self, Account, AccountError, AccountService, Pkce, Workspace, AUTH_CALLBACK_SCHEME},
    links::{self, BrowserSignIn, Target},
    local, menu, native, platform,
    store::{Keychain, Store},
};

pub const MAIN_WINDOW: &str = "main";
pub const LAUNCHER: &str = "launcher";
const BLACK: Color = Color(0, 0, 0, 255);
/// The app's own commands an open workspace may call (see workspace-bridge.js).
const WORKSPACE_PERMISSIONS: [&str; 4] = [
    "allow-native-sign-out",
    "allow-native-show-workspace-list",
    "allow-native-start-dictation",
    "allow-native-stop-dictation",
];

/// How long a pop-up that is still blank stays hidden (`open_popup`).
const POPUP_HIDDEN_FOR: Duration = Duration::from_secs(2);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// What the start screen shows (ui/launcher.js renders it).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherState {
    /// "start" | "workspaces"
    pub screen: &'static str,
    pub busy: bool,
    /// While signing in: "window" | "browser"
    pub sign_in_where: Option<&'static str>,
    pub error: Option<&'static str>,
    pub error_message: Option<String>,
    pub account: Option<Account>,
    pub workspaces: Vec<Workspace>,
    /// The App Store listing of a shared link that waits for a workspace:
    /// the next one opened starts on it.
    pub shared_app: Option<String>,
    /// Whether it waits for you: the app looked, and couldn't open it by itself.
    pub shared_app_asks: bool,
    /// Whether this computer can host workspaces (local/mod.rs).
    pub local_available: bool,
    /// Where it could once WSL is added (Windows): how far adding it from
    /// here got. Filled in when published.
    pub wsl_setup: Option<local::setup::SetupView>,
    /// What this computer needs before it can host one (Linux), while it
    /// lacks something. Filled in when published.
    pub linux_setup: Option<local::linux::SetupView>,
    /// The sizes a new local workspace may take, and the one to propose; set
    /// when this computer can host and gives workspaces a size (not on WSL).
    /// Filled in when published.
    pub local_sizes: Option<local::machine::SizeBounds>,
    /// The drives a new local workspace may go on, where it can choose (WSL);
    /// filled in when published.
    pub local_drives: Option<local::DriveChoice>,
    /// The workspaces this computer hosts; filled in when published.
    pub local: Vec<local::LocalView>,
    /// Why the last New workspace couldn't begin; filled in when published.
    pub local_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub origin: String,
    /// The workspace view's label: a new one for every opening.
    pub label: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Bounds {
    x: Option<f64>,
    y: Option<f64>,
    width: f64,
    height: f64,
    maximized: bool,
}

pub struct Inner {
    pub store: Store,
    pub state: LauncherState,
    pub current: Option<Current>,
    pending: Option<Pkce>,
    /// Moves on whenever a sign-in starts or stops, or the account signs out.
    /// A sign-in or workspace list that was awaiting the network when it moved
    /// belongs to an older session and is dropped, not saved.
    epoch: u64,
    /// The latest open asked for and not yet shown (its id), else 0: only it
    /// may replace the shown workspace (`claim_open`).
    opening: u64,
    sign_in_window: Option<String>,
    pending_links: Vec<String>,
    ready: bool,
    zoom: f64,
}

impl Inner {
    /// Whether `pkce` is still the sign-in in progress.
    fn is_attempt(&self, pkce: &Pkce) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.state == pkce.state)
    }

    /// Makes `pkce` the sign-in in progress, replacing any other.
    fn start_attempt(&mut self, pkce: Pkce) {
        self.pending = Some(pkce);
        self.epoch += 1;
    }

    /// Stops any sign-in in progress, and anything still awaited for the old session.
    fn stop_attempts(&mut self) {
        self.pending = None;
        self.epoch += 1;
    }

    /// Takes the answer to `pkce`, once: the epoch its result may be saved
    /// in, or None when it was cancelled, replaced or already answered.
    fn claim_answer(&mut self, pkce: &Pkce) -> Option<u64> {
        self.end_attempt(pkce).then_some(self.epoch)
    }

    /// Records a just-built sign-in window as the open one, unless its
    /// sign-in was cancelled or replaced while the window was being built
    /// (sign-in starts off the main thread, so Cancel can run meanwhile).
    /// False: the window is stale and must be closed, not tracked.
    fn adopt_sign_in_window(&mut self, pkce: &Pkce, label: &str) -> bool {
        let current = self.is_attempt(pkce);
        if current {
            self.sign_in_window = Some(label.to_string());
        }
        current
    }

    /// Makes open `id` the latest one asked for, and gives the session it
    /// belongs to: a newer open, the workspace list or Sign out replaces it
    /// before it shows anything.
    fn begin_open(&mut self, id: u64) -> u64 {
        self.opening = id;
        self.epoch
    }

    /// No open asked for so far may show its workspace (the list was chosen).
    fn withdraw_opens(&mut self) {
        self.opening = 0;
    }

    /// Makes open `id` the shown workspace, if it is still the latest open of
    /// a session that hasn't signed out (`epoch`), and gives back the one it
    /// replaces to close. Err: it is stale, and nothing changes.
    fn claim_open(&mut self, id: u64, epoch: u64, current: Current) -> Result<Option<Current>, ()> {
        if self.opening != id || self.epoch != epoch {
            return Err(());
        }
        self.opening = 0;
        self.zoom = 1.0;
        Ok(self.current.replace(current))
    }

    /// The page the workspace at `url` opens on: the waiting shared app's, now
    /// delivered, or its own. The app waits on if this one can't take it: apps
    /// are installed by a workspace's owner, and one not running shows no page.
    fn first_page(&mut self, url: &str) -> String {
        let takes_it = |item: &Workspace| item.kind != "shared" && item.status == "running";
        if self.state.workspaces.iter().any(|item| item.url == url && !takes_it(item)) {
            return url.to_string();
        }
        match self.state.shared_app.take() {
            Some(listing) => account::store_page(url, &listing),
            None => url.to_string(),
        }
    }

    /// Signs out in one step: forgets the account, moves the session on (so
    /// nothing begun in it shows, saves or hands over anything later) and
    /// takes the shown workspace for the caller to close. One step under one
    /// lock, so no open can take the window between the two.
    fn end_session(&mut self) -> Option<Current> {
        self.store.clear_account();
        self.stop_attempts();
        self.current.take()
    }

    /// Whether the open whose view is `label`, from session `epoch`, is still
    /// the shown workspace: then its page may load (with any sign-in pass),
    /// under this same lock so Sign out comes wholly before or after.
    fn still_open(&self, label: &str, epoch: u64) -> bool {
        self.epoch == epoch && self.current.as_ref().is_some_and(|current| current.label == label)
    }

    /// Ends this sign-in if it is still the one in progress; false when a
    /// cancel or a newer sign-in already replaced it.
    fn end_attempt(&mut self, pkce: &Pkce) -> bool {
        let current = self.is_attempt(pkce);
        if current {
            self.pending = None;
        }
        current
    }
}

pub struct Desktop {
    inner: Mutex<Inner>,
    pub account: AccountService,
    account_origin: String,
}

impl Desktop {
    pub fn new(app: &AppHandle) -> Self {
        let dir = app.path().app_data_dir().expect("the app has a data folder");
        // Development builds can talk to a stand-in mobius.you (see e2e/).
        let base_url = if cfg!(debug_assertions) {
            std::env::var("MOBIUS_DESKTOP_BASE_URL").unwrap_or_else(|_| account::MOBIUS_BASE_URL.into())
        } else {
            account::MOBIUS_BASE_URL.into()
        };
        let account = AccountService::new(&base_url);
        let account_origin =
            Url::parse(&account.base_url).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
        Self {
            inner: Mutex::new(Inner {
                store: Store::new(dir, Box::new(Keychain)),
                state: LauncherState { screen: "start", ..Default::default() },
                current: None,
                pending: None,
                epoch: 0,
                opening: 0,
                sign_in_window: None,
                pending_links: Vec::new(),
                ready: false,
                zoom: 1.0,
            }),
            account,
            account_origin,
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub fn desktop(app: &AppHandle) -> tauri::State<'_, Desktop> {
    app.state::<Desktop>()
}

fn device_name() -> String {
    let kind = if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(windows) {
        "Windows PC"
    } else {
        "Linux computer"
    };
    format!("{kind} (Möbius desktop)")
}

fn open_external(app: &AppHandle, url: &str) {
    let _ = app.opener().open_url(url, None::<&str>);
}

// ---- startup ----

pub fn start(app: &AppHandle) {
    let links = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        if inner.store.load_token().is_some() {
            inner.state.account = inner.store.get("account");
            inner.state.workspaces = inner.store.get("workspaces").unwrap_or_default();
            inner.state.screen = "workspaces";
        }
        inner.ready = true;
        std::mem::take(&mut inner.pending_links)
    };
    create_window(app);
    menu::rebuild(app);
    for link in links {
        receive_link(app, link);
    }
    let last: Option<String> = {
        let desktop = desktop(app);
        let inner = desktop.lock();
        // Opened with a shared app's link: the app chooses the workspace.
        if inner.state.screen == "workspaces" && inner.state.shared_app.is_none() {
            inner.store.get("lastWorkspace")
        } else {
            None
        }
    };
    if desktop(app).lock().state.screen == "workspaces" {
        if let Some(last) = last {
            match local::id_for(app, &last) {
                // It may have been stopped meanwhile: open starts it first.
                Some(id) => local::open(app, &id),
                None => spawn_open_workspace(app, last),
            }
        }
        spawn_refresh(app);
        local::spawn_refresh(app);
    }
    publish(app);
}

// ---- window ----

fn main_window(app: &AppHandle) -> Option<Window> {
    app.get_window(MAIN_WINDOW)
}

fn create_window(app: &AppHandle) {
    let bounds: Bounds = desktop(app).lock().store.get("windowBounds").unwrap_or(Bounds {
        width: 1280.0,
        height: 820.0,
        ..Default::default()
    });
    let mut builder = tauri::window::WindowBuilder::new(app, MAIN_WINDOW)
        .title("Möbius")
        .inner_size(bounds.width.max(380.0), bounds.height.max(500.0))
        .min_inner_size(380.0, 500.0)
        .background_color(BLACK)
        .visible(false);
    if let (Some(x), Some(y)) = (bounds.x, bounds.y) {
        builder = builder.position(x, y);
    } else {
        builder = builder.center();
    }
    let window = match builder.build() {
        Ok(window) => window,
        Err(error) => {
            eprintln!("Möbius couldn't open its window: {error}");
            return app.exit(1);
        }
    };
    if bounds.maximized {
        let _ = window.maximize();
    }
    let size =
        window.inner_size().ok().and_then(|size| window.scale_factor().ok().map(|scale| size.to_logical::<f64>(scale)));
    // Under `tauri dev` the start screen is served by the CLI, at the dev URL.
    let dev_origin = app
        .config()
        .build
        .dev_url
        .as_ref()
        .filter(|_| tauri::is_dev())
        .map(|url| url.origin().ascii_serialization());
    let launcher = WebviewBuilder::new(LAUNCHER, WebviewUrl::App("index.html".into()))
        .background_color(BLACK)
        // The start screen never goes anywhere by itself.
        .on_navigation(move |url| links::launcher_navigation_allowed(url, dev_origin.as_deref()))
        .on_new_window(|_, _| NewWindowResponse::Deny);
    let size = size.unwrap_or(LogicalSize::new(1280.0, 820.0));
    if let Err(error) = window.add_child(launcher, LogicalPosition::new(0.0, 0.0), size) {
        eprintln!("Möbius couldn't show its start screen: {error}");
    }
    fill_window(&window);
    let handle = app.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
            if let Some(window) = main_window(&handle) {
                fill_window(&window);
            }
        }
        WindowEvent::CloseRequested { api, .. } => {
            save_bounds(&handle);
            // On a Mac the app stays running with its window hidden, ready for the Dock.
            if cfg!(target_os = "macos") {
                api.prevent_close();
                if let Some(window) = main_window(&handle) {
                    let _ = window.hide();
                }
            } else {
                handle.exit(0);
            }
        }
        _ => {}
    });
    let _ = window.show();
}

/// Every view in the window covers all of it, and the app keeps it that way
/// itself. Tauri's auto_resize would instead keep each view's share of the
/// window as measured when the view was added. The window can still be growing
/// at that moment (restoring maximized at launch, entering full screen), so
/// the share came out below 1 and the workspace stayed in a corner of the window.
fn fill_window(window: &Window) {
    let Ok(size) = window.inner_size() else { return };
    let bounds = Rect { position: PhysicalPosition::new(0, 0).into(), size: size.into() };
    for view in window.webviews() {
        let _ = view.set_bounds(bounds);
    }
}

fn save_bounds(app: &AppHandle) {
    let Some(window) = main_window(app) else { return };
    let maximized = window.is_maximized().unwrap_or(false);
    let Ok(scale) = window.scale_factor() else { return };
    let mut bounds: Bounds = desktop(app).lock().store.get("windowBounds").unwrap_or_default();
    bounds.maximized = maximized;
    // A maximized window keeps the size it returns to.
    if !maximized {
        if let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) {
            let position = position.to_logical::<f64>(scale);
            let size = size.to_logical::<f64>(scale);
            bounds =
                Bounds { x: Some(position.x), y: Some(position.y), width: size.width, height: size.height, maximized };
        }
    }
    if bounds.width > 0.0 {
        desktop(app).lock().store.set("windowBounds", Some(bounds));
    }
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn set_title(app: &AppHandle, title: &str) {
    if let Some(window) = main_window(app) {
        let _ = window.set_title(title);
    }
}

// ---- workspaces ----

pub fn current_workspace_view(app: &AppHandle) -> Option<Webview> {
    let label = desktop(app).lock().current.as_ref().map(|current| current.label.clone())?;
    app.get_webview(&label)
}

fn is_current(app: &AppHandle, label: &str) -> bool {
    desktop(app).lock().current.as_ref().is_some_and(|current| current.label == label)
}

pub fn spawn_open_workspace(app: &AppHandle, url: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { open_workspace(&app, url, None, None).await });
}

/// Opens a workspace this computer hosts, unless Stop or Delete cancelled
/// `ticket` before its view is in place. `minted` is a sign-in pass Create
/// already made for a brand-new machine (it bootstrapped the owner); any other
/// open passes None and mints its own once the workspace has an owner.
pub fn spawn_open_local_workspace(app: &AppHandle, url: String, ticket: local::OpenTicket, minted: Option<String>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { open_workspace(&app, url, Some(ticket), minted).await });
}

/// The bridge the Möbius shell looks for, in the workspace's own top-level page only.
fn bridge_script(origin: &str, can_dictate: bool, sign_in_pass: Option<&str>) -> String {
    include_str!("workspace-bridge.js")
        .replace("__ORIGIN__", &serde_json::to_string(origin).unwrap_or_default())
        .replace("__CAN_DICTATE__", if can_dictate { "true" } else { "false" })
        // A string when the shell should sign itself in on this open, else null.
        // serde_json escapes it, so an opaque pass can't break out of the script.
        .replace("__SIGN_IN_PASS__", &serde_json::to_string(&sign_in_pass).unwrap_or_else(|_| "null".into()))
}

pub async fn open_workspace(app: &AppHandle, url: String, ticket: Option<local::OpenTicket>, minted: Option<String>) {
    // A workspace this computer hosts is plain http on its loopback, and
    // signs people in itself: mobius.you has no hand-off for it.
    let hosted_here = local::origin_of(app, &url);
    let Some(origin) = account::workspace_origin(&url).or(hosted_here.clone()) else { return };
    let Some(window) = main_window(app) else { return };
    // An open Stop or Delete cancelled first doesn't happen.
    let hosting = app.state::<local::Hosting>();
    if ticket.as_ref().is_some_and(|ticket| hosting.hold(ticket).is_none()) {
        return;
    }
    // Until it can show its workspace, the open changes nothing: the shown
    // workspace, the title and the one reopened at the next launch stay.
    let id = next_id();
    let label = format!("workspace-{id}");
    let (token, epoch) = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        (inner.store.token(), inner.begin_open(id))
    };
    let Some(token) = token else { return signed_out(app, None) };

    // A workspace this computer hosts opens in a fresh window with no stored
    // session, so it would ask the owner to sign in again. Create already minted
    // a pass (`minted`) when it bootstrapped the owner; any other open of a
    // hosted workspace works out how to sign in now (`local::sign_in`). The
    // bridge places a pass on the workspace's own page. Decided before the hold
    // below, so Stop and Delete can still cancel the open meanwhile.
    let sign_in_pass = match minted {
        Some(pass) => Some(pass),
        None if hosted_here.is_some() => match local::sign_in(app, &url).await {
            local::SignIn::With(pass) => Some(pass),
            local::SignIn::Ask => None,
            // Couldn't confirm the owner and couldn't mint: don't drop a
            // desktop-created owner (who has no browser password) on the sign-in
            // page. Leave the launcher up and refresh it, so Open or Check again
            // can retry once Möbius answers.
            local::SignIn::KeepLauncher => {
                local::spawn_refresh(app);
                return;
            }
        },
        None => None,
    };
    // Stop and Delete wait while the view is put in place, then close it. Held
    // from here, with no wait until it is let go.
    let held = match &ticket {
        Some(ticket) => match hosting.hold(ticket) {
            Some(held) => Some(held),
            None => return,
        },
        None => None,
    };
    // Only now does the open replace the shown workspace, and only if no newer
    // open, the workspace list or Sign out came while it waited.
    let (replaced, name, page) = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        let name = inner
            .state
            .workspaces
            .iter()
            .find(|item| account::workspace_origin(&item.url).as_deref() == Some(origin.as_str()))
            .map(|item| item.name.clone())
            .unwrap_or_else(|| {
                Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
            });
        match inner.claim_open(id, epoch, Current { origin: origin.clone(), label: label.clone() }) {
            Ok(replaced) => (replaced, name, inner.first_page(&url)),
            Err(()) => return,
        }
    };
    put_away(app, replaced);
    set_title(app, &format!("{name} — Möbius"));

    // This view, on this workspace's own address only, may call the workspace's commands.
    let mut capability =
        CapabilityBuilder::new(format!("workspace-{id}")).remote(format!("{origin}/*")).webview(label.clone());
    for permission in WORKSPACE_PERMISSIONS {
        capability = capability.permission(permission);
    }
    if let Err(error) = app.add_capability(capability) {
        eprintln!("Couldn't allow the workspace's bridge: {error}");
    }

    let page_rule = workspace_page_rule(app, &origin);
    let builder = workspace_view(app, &label, &origin, page_rule.clone(), sign_in_pass.as_deref());
    let size = window
        .inner_size()
        .ok()
        .and_then(|size| window.scale_factor().ok().map(|scale| size.to_logical::<f64>(scale)))
        .unwrap_or(LogicalSize::new(1280.0, 820.0));
    let view = match window.add_child(builder, LogicalPosition::new(0.0, 0.0), size) {
        Ok(view) => view,
        Err(error) => {
            eprintln!("Couldn't open the workspace: {error}");
            return discard_open(app, &label);
        }
    };
    // The window may have changed size since it was measured above.
    fill_window(&window);
    platform::guard_main_frame(&view, Box::new(page_rule));
    platform::guard_permissions(&view, workspace_permission_rule(&origin));
    // The workspace takes the whole window: on Linux a window's views share
    // its height rather than lying on top of each other, so the list steps aside.
    if let Some(launcher) = app.get_webview(LAUNCHER) {
        let _ = launcher.hide();
    }
    let _ = view.set_focus();
    // Reopened at the next launch only once it is in place, and still shown.
    let shown = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        let shown = inner.still_open(&label, epoch);
        if shown {
            inner.store.set("lastWorkspace", Some(&url));
        }
        shown
    };
    if !shown {
        // Sign out or a newer open came while the view was put in place.
        return discard_open(app, &label);
    }
    menu::rebuild(app);
    drop(held);

    if hosted_here.is_some() {
        return load_if_still_open(app, &view, &label, epoch, page, BTreeMap::new());
    }
    let account = desktop(app).account.clone();
    let first = match account.web_session(&token, &page).await {
        Ok(session) => session,
        Err(AccountError::Unauthorized) => {
            if is_current(app, &label) {
                signed_out(app, Some("expired"));
            }
            return;
        }
        // Without a hand-off the workspace still opens; it asks to sign in itself.
        Err(_) => account::WebSession { url: page, headers: BTreeMap::new() },
    };
    load_if_still_open(app, &view, &label, epoch, first.url, first.headers);
}

/// Loads an open's page, with any sign-in hand-off, only while it is still the
/// shown workspace of the session that asked for it. Checked and sent under
/// the lock Sign out takes to move the session on, so a pass is never handed
/// over after Sign out (sending only queues the load for the main thread).
fn load_if_still_open(
    app: &AppHandle,
    view: &Webview,
    label: &str,
    epoch: u64,
    url: String,
    headers: BTreeMap<String, String>,
) {
    let desktop = desktop(app);
    let inner = desktop.lock();
    if inner.still_open(label, epoch) {
        platform::load_with_headers(view, url, headers);
    }
}

/// Closes the view of an open that lost its place while it was put in, and
/// the workspace too while it is still the shown one.
fn discard_open(app: &AppHandle, label: &str) {
    let ours = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        if inner.current.as_ref().is_some_and(|current| current.label == label) {
            inner.current.take()
        } else {
            None
        }
    };
    if ours.is_some() {
        return put_away(app, ours);
    }
    native::dictation::stop_for(label);
    if let Some(view) = app.get_webview(label) {
        let _ = view.close();
    }
    // Nothing else is shown (Sign out closed it): the list comes back.
    if desktop(app).lock().current.is_none() {
        put_away(app, None);
    }
}

/// Where the workspace page itself may go: its own address and mobius.you
/// stay in the app, other web pages open in the browser, the rest is refused.
fn workspace_page_rule(app: &AppHandle, origin: &str) -> impl Fn(&Url) -> bool + Clone + Send + 'static {
    let app = app.clone();
    let origin = origin.to_string();
    let account_origin = desktop(&app).account_origin.clone();
    move |url: &Url| match links::navigation_target(url, &origin, &account_origin) {
        Target::Stay => true,
        Target::External => {
            open_external(&app, url.as_str());
            false
        }
        _ => false,
    }
}

/// A navigation check that may be a frame's (links::NAVIGATIONS_INCLUDE_FRAMES):
/// only what is never a web page is decided here.
fn frame_safe(app: &AppHandle, url: &Url) -> bool {
    match links::any_frame_target(url, AUTH_CALLBACK_SCHEME) {
        Target::Stay => true,
        Target::External => {
            open_external(app, url.as_str());
            false
        }
        _ => false,
    }
}

fn workspace_view(
    app: &AppHandle,
    label: &str,
    origin: &str,
    page_rule: impl Fn(&Url) -> bool + Send + 'static,
    sign_in_pass: Option<&str>,
) -> WebviewBuilder<tauri::Wry> {
    let navigate_app = app.clone();
    let popup_app = app.clone();
    let popup_origin = origin.to_string();
    let load_label = label.to_string();
    let initial = Url::parse("about:blank").expect("about:blank");
    let builder = WebviewBuilder::new(label, WebviewUrl::External(initial))
        .initialization_script(bridge_script(origin, native::dictation::available(), sign_in_pass))
        .background_color(BLACK)
        .devtools(true)
        // Files dropped on the page reach it as the web's own drop events, as
        // in a browser (attaching to a message); Tauri would keep them itself.
        // A drop the page ignores doesn't navigate: `file:` is refused below.
        .disable_drag_drop_handler()
        // The page's own rule is applied here on Windows, and when its
        // response arrives elsewhere (platform::guard_main_frame).
        .on_navigation(
            move |url| if links::NAVIGATIONS_INCLUDE_FRAMES { frame_safe(&navigate_app, url) } else { page_rule(url) },
        )
        .on_new_window(move |url, features| match links::popup_target(&url, &popup_origin) {
            Target::Child => open_popup(&popup_app, features),
            Target::External => {
                open_external(&popup_app, url.as_str());
                NewWindowResponse::Deny
            }
            _ => NewWindowResponse::Deny,
        })
        // Dictation belongs to one page: a new page ends it.
        .on_page_load(move |_, payload| {
            if payload.event() == PageLoadEvent::Started {
                native::dictation::stop_for(&load_label);
            }
        });
    // Permissions are answered by platform::guard_permissions, which knows who
    // asks. On a Mac, Tauri's engine grants the camera and microphone when no
    // rule is given, so until that guard is in place they are refused here.
    #[cfg(target_os = "macos")]
    let builder = builder.on_permission_request(|_, _| PermissionResponse::Deny);
    builder
}

/// What the Möbius shell may ask for, and only from the workspace's own
/// address: never another site's frame inside it, mobius.you or a pop-up.
fn workspace_permission_rule(origin: &str) -> platform::Allow {
    let origin = origin.to_string();
    Box::new(move |kind, requester| {
        matches!(
            kind,
            PermissionKind::Microphone
                | PermissionKind::Camera
                | PermissionKind::Notifications
                | PermissionKind::ClipboardRead
                | PermissionKind::PointerLock
                | PermissionKind::FileSystemAccess
        ) && links::is_workspace_requester(requester, &origin)
    })
}

/// A window the workspace opens: integrations open a blank one, then send it
/// to a provider's sign-in, which comes back to the page that opened it.
/// Claude's and Google's continue in the computer's browser instead. It stays
/// hidden until it is known to be needed, so one that isn't never flashes up.
fn open_popup(app: &AppHandle, features: tauri::webview::NewWindowFeatures) -> NewWindowResponse<tauri::Wry> {
    let label = format!("popup-{}", next_id());
    let opener = app.clone();
    let (navigate_app, navigate_label) = (app.clone(), label.clone());
    let left_blank = AtomicBool::new(false);
    let blank = Url::parse("about:blank").expect("about:blank");
    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(blank))
        .title("Möbius")
        .inner_size(520.0, 720.0)
        .window_features(features)
        .visible(false)
        .on_navigation(move |url| {
            if !links::popup_navigation_allowed(url) {
                return false;
            }
            if url.as_str() == "about:blank" {
                return true;
            }
            // Only from the blank page: a sign-in already under way here keeps
            // its cookies here, and a frame of its page may show Google's too.
            if !left_blank.load(Ordering::Relaxed) {
                if let Some(provider) = links::browser_sign_in(url) {
                    let (app, label, url) = (navigate_app.clone(), navigate_label.clone(), url.clone());
                    // Acted on after this check returns, never inside it.
                    tauri::async_runtime::spawn(async move { continue_popup_in_browser(&app, &label, &url, provider) });
                    return false;
                }
            }
            if !left_blank.swap(true, Ordering::Relaxed) {
                let (app, label) = (navigate_app.clone(), navigate_label.clone());
                tauri::async_runtime::spawn(async move { show_popup(&app, &label) });
            }
            true
        })
        // A pop-up shows a provider's sign-in, often another site than the
        // workspace's: it uses no camera, microphone or the like. Said here,
        // as on a Mac Tauri's engine grants them when nothing is said.
        .on_permission_request(|_, _| PermissionResponse::Deny)
        .on_new_window(move |url, _| {
            if links::popup_navigation_allowed(&url) {
                open_external(&opener, url.as_str());
            }
            NewWindowResponse::Deny
        });
    match builder.build() {
        Ok(window) => {
            #[cfg(not(target_os = "macos"))]
            let _ = window.remove_menu();
            let closing = window.clone();
            platform::on_page_close(window.as_ref(), move || {
                // After the page's own call returns, never inside it.
                let window = closing.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = window.close();
                });
            });
            // A page may also fill its blank window itself, or take long to send it on.
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(POPUP_HIDDEN_FOR).await;
                show_popup(&app, &label);
            });
            NewWindowResponse::Create { window }
        }
        Err(_) => NewWindowResponse::Deny,
    }
}

/// Shows a pop-up that is still hidden; one already shown isn't raised again.
fn show_popup(app: &AppHandle, label: &str) {
    if let Some(popup) = app.get_webview_window(label) {
        if !popup.is_visible().unwrap_or(false) {
            let _ = popup.show();
        }
    }
}

/// Opens a pop-up's sign-in in the computer's browser. Claude's pop-up closes,
/// as the workspace itself asks for the code; any other, or one whose browser
/// didn't open, says where to continue (popup-in-browser.js).
fn continue_popup_in_browser(app: &AppHandle, label: &str, url: &Url, provider: BrowserSignIn) {
    let open = || app.opener().open_url(url.as_str(), None::<&str>).is_ok();
    if provider == BrowserSignIn::Claude && open() {
        if let Some(popup) = app.get_webview_window(label) {
            let _ = popup.close();
        }
        return;
    }
    if let Some(popup) = app.get_webview_window(label) {
        let address = serde_json::to_string(url.as_str()).unwrap_or_else(|_| "null".into());
        let _ = popup.eval(include_str!("popup-in-browser.js").replace("__URL__", &address));
    }
    show_popup(app, label);
    // Last, so the browser comes up in front of the pop-up.
    if provider != BrowserSignIn::Claude {
        open();
    }
}

pub fn close_workspace(app: &AppHandle) {
    let current = desktop(app).lock().current.take();
    put_away(app, current);
}

/// Closes `current`, taken from the shown workspace, and brings the list back.
fn put_away(app: &AppHandle, current: Option<Current>) {
    if let Some(current) = current {
        native::dictation::stop_for(&current.label);
        if let Some(view) = app.get_webview(&current.label) {
            let _ = view.close();
        }
    }
    set_title(app, "Möbius");
    if let Some(launcher) = app.get_webview(LAUNCHER) {
        let _ = launcher.show();
        let _ = launcher.set_focus();
    }
}

pub fn show_workspace_list(app: &AppHandle) {
    // An open still on its way doesn't take the window back from the list.
    desktop(app).lock().withdraw_opens();
    close_workspace(app);
    desktop(app).lock().store.set::<String>("lastWorkspace", None);
    menu::rebuild(app);
    spawn_refresh(app);
    // Also re-check what each hosted workspace knows of its owner, so the list
    // reflects the current setup state (no retired code, Open can recover). The
    // launcher refreshes this on focus; reaching the list from the menu didn't.
    local::spawn_refresh(app);
}

/// Where a shared app opens.
#[derive(Debug, PartialEq, Eq)]
enum SharedAppPlace {
    /// Your only running workspace, at this address.
    Workspace(String),
    /// The same, hosted on this computer: its id.
    HostedHere(String),
    /// You choose from the list.
    Ask,
    /// You have no workspace of your own.
    Nowhere,
}

/// `hosted_here`: the workspaces on this computer, and whether each is running.
fn shared_app_place(workspaces: &[Workspace], hosted_here: &[(String, bool)]) -> SharedAppPlace {
    let own: Vec<_> = workspaces.iter().filter(|item| item.kind != "shared").collect();
    let running: Vec<_> = own.iter().filter(|item| item.status == "running").collect();
    let running_here: Vec<_> = hosted_here.iter().filter(|(_, running)| *running).collect();
    match (running.as_slice(), running_here.as_slice()) {
        ([item], []) => SharedAppPlace::Workspace(item.url.clone()),
        ([], [(id, _)]) => SharedAppPlace::HostedHere(id.clone()),
        _ if own.is_empty() && hosted_here.is_empty() => SharedAppPlace::Nowhere,
        _ => SharedAppPlace::Ask,
    }
}

/// Opens the shared app that waits, on its App Store page: in your workspace
/// if exactly one is running, else in the one you choose from the list. Signed
/// out, it waits for the sign-in.
async fn open_shared_app(app: &AppHandle) {
    show_window(app);
    if desktop(app).lock().state.screen != "workspaces" {
        return publish(app);
    }
    refresh_workspaces(app).await;
    local::refresh(app).await;
    let hosted_here: Vec<_> =
        local::views(app).into_iter().map(|item| (item.id, item.status == "running")).collect();
    let place = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        // Signed out, or a workspace was opened on it, meanwhile.
        if inner.state.screen != "workspaces" || inner.state.shared_app.is_none() {
            return;
        }
        let place = shared_app_place(&inner.state.workspaces, &hosted_here);
        // Nothing to choose: whatever is open stays open. (The list says why it couldn't load.)
        if place == SharedAppPlace::Nowhere && inner.current.is_some() && inner.state.error.is_none() {
            inner.state.shared_app = None;
            drop(inner);
            return say_shared_app_needs_own(app);
        }
        inner.state.shared_app_asks = matches!(place, SharedAppPlace::Ask | SharedAppPlace::Nowhere);
        place
    };
    match place {
        SharedAppPlace::Workspace(url) => open_workspace(app, url, None, None).await,
        SharedAppPlace::HostedHere(id) => local::open(app, &id),
        SharedAppPlace::Ask | SharedAppPlace::Nowhere => show_workspace_list(app),
    }
}

fn say_shared_app_needs_own(app: &AppHandle) {
    let mut dialog = app
        .dialog()
        .message("You don't have one yet. You can set one up on mobius.you.")
        .title("The app you were sent needs a workspace of your own")
        .kind(MessageDialogKind::Info);
    if let Some(window) = main_window(app) {
        dialog = dialog.parent(&window);
    }
    dialog.show(|_| {});
}

pub fn spawn_refresh(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { refresh_workspaces(&app).await });
}

pub async fn refresh_workspaces(app: &AppHandle) {
    let (token, epoch) = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        let Some(token) = inner.store.token() else {
            drop(inner);
            return signed_out(app, None);
        };
        inner.state.busy = inner.state.workspaces.is_empty();
        inner.state.error = None;
        inner.state.error_message = None;
        (token, inner.epoch)
    };
    publish(app);
    let result = desktop(app).account.workspaces(&token).await;
    {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        // Signed out (and perhaps in again) meanwhile: this list, or this
        // refusal, is about a session that is gone.
        if inner.epoch != epoch {
            return;
        }
        inner.state.busy = false;
        match result {
            Ok(list) => {
                inner.store.set("workspaces", Some(&list));
                inner.state.workspaces = list;
            }
            Err(AccountError::Unauthorized) => {
                drop(inner);
                return signed_out(app, Some("expired"));
            }
            Err(AccountError::Network) => inner.state.error = Some("network"),
            Err(_) => inner.state.error = Some("workspaces"),
        }
    }
    publish(app);
    menu::rebuild(app);
}

// ---- sign-in ----

pub fn begin_sign_in(app: &AppHandle, force_login: bool) {
    close_sign_in(app);
    let pkce = account::new_pkce();
    let url = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        inner.start_attempt(pkce.clone());
        inner.state.busy = true;
        inner.state.sign_in_where = Some("window");
        inner.state.error = None;
        inner.state.error_message = None;
        account::authorize_url(&pkce, force_login, None, &desktop.account.base_url)
    };
    publish(app);
    if use_sign_in_sheet() {
        sign_in_with_sheet(app, pkce, url, force_login);
    } else {
        open_sign_in_window(app, pkce, url);
    }
}

/// Whether this sign-in is still the one in progress.
fn is_pending(app: &AppHandle, pkce: &Pkce) -> bool {
    desktop(app).lock().is_attempt(pkce)
}

/// On a Mac, the system sign-in sheet: Google works in it too. The tests can
/// ask for the app's own window instead.
fn use_sign_in_sheet() -> bool {
    native::sign_in_sheet::available()
        && !(cfg!(debug_assertions) && std::env::var_os("MOBIUS_DESKTOP_SIGN_IN_WINDOW").is_some())
}

fn sign_in_with_sheet(app: &AppHandle, pkce: Pkce, url: String, force_login: bool) {
    let handle = app.clone();
    // "Use a different account" ignores the sign-ins Safari remembers.
    native::sign_in_sheet::sign_in(app, url.clone(), force_login, move |result| {
        let app = handle;
        if !is_pending(&app, &pkce) {
            return;
        }
        match result {
            Ok(link) => receive_link(&app, link),
            // The sheet couldn't open at all: the app's own window still works.
            Err(native::sign_in_sheet::SheetError::Start) => open_sign_in_window(&app, pkce, url),
            Err(error) => {
                desktop(&app).lock().pending = None;
                sign_in_ended(
                    &app,
                    if error == native::sign_in_sheet::SheetError::Cancelled { None } else { Some("signin") },
                );
            }
        }
    });
}

/// The mobius.you sign-in page in a small window of the app. Email and Apple
/// finish here and the window catches the answer itself. Google refuses to
/// sign in inside apps, so choosing it continues this same sign-in in the
/// browser.
fn open_sign_in_window(app: &AppHandle, pkce: Pkce, url: String) {
    let Ok(url) = Url::parse(&url) else { return };
    let label = format!("sign-in-{}", next_id());
    let page_rule = sign_in_page_rule(app, &pkce, &label);
    let navigation_rule = page_rule.clone();
    let navigate_app = app.clone();
    let popup_app = app.clone();
    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
        .title("Sign in to Möbius")
        .inner_size(480.0, 720.0)
        .min_inner_size(360.0, 480.0)
        .background_color(BLACK)
        // Its web data is kept in memory only.
        .incognito(true)
        // The page's own rule is applied here on Windows, and when its
        // response arrives elsewhere; the sign-in's answer is caught here.
        .on_navigation(move |target| {
            if !links::NAVIGATIONS_INCLUDE_FRAMES {
                return navigation_rule(target);
            }
            match links::any_frame_target(target, AUTH_CALLBACK_SCHEME) {
                Target::Callback => navigation_rule(target),
                _ => frame_safe(&navigate_app, target),
            }
        })
        .on_new_window(move |target, _| {
            if matches!(target.scheme(), "http" | "https") {
                open_external(&popup_app, target.as_str());
            }
            NewWindowResponse::Deny
        });
    let window = match builder.build() {
        Ok(window) => window,
        Err(_) => {
            if desktop(app).lock().end_attempt(&pkce) {
                sign_in_ended(app, Some("signin"));
            }
            return;
        }
    };
    platform::guard_main_frame(window.as_ref(), Box::new(page_rule));
    #[cfg(not(target_os = "macos"))]
    let _ = window.remove_menu();
    if !desktop(app).lock().adopt_sign_in_window(&pkce, &label) {
        let _ = window.close();
        return;
    }
    let closed_app = app.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::Destroyed = event {
            let app = closed_app.clone();
            let desktop = desktop(&app);
            let mut inner = desktop.lock();
            if inner.sign_in_window.as_deref() != Some(label.as_str()) {
                return;
            }
            inner.sign_in_window = None;
            // Closed by hand before finishing: the sign-in is cancelled.
            let mine = inner.pending.as_ref().is_some_and(|pending| pending.state == pkce.state);
            if mine && inner.state.sign_in_where == Some("window") {
                inner.pending = None;
                drop(inner);
                sign_in_ended(&app, None);
            }
        }
    });
}

/// Where the sign-in page may go (links::sign_in_target): mobius.you and
/// Apple stay, the answer is caught, Google continues in the browser, other
/// pages open there.
fn sign_in_page_rule(app: &AppHandle, pkce: &Pkce, label: &str) -> impl Fn(&Url) -> bool + Clone + Send + 'static {
    let (app, pkce, label) = (app.clone(), pkce.clone(), label.to_string());
    let account_origin = desktop(&app).account_origin.clone();
    move |target: &Url| {
        let where_to = links::sign_in_target(target, &account_origin, AUTH_CALLBACK_SCHEME);
        if where_to == Target::Stay {
            return true;
        }
        let (app, pkce, label, target) = (app.clone(), pkce.clone(), label.clone(), target.to_string());
        // Acted on after this check returns, never inside it.
        tauri::async_runtime::spawn(async move {
            let current =
                desktop(&app).lock().sign_in_window.as_deref() == Some(label.as_str()) && is_pending(&app, &pkce);
            if !current {
                return;
            }
            match where_to {
                // The window closes once the answer proves to be this sign-in's.
                Target::Callback => receive_link(&app, target),
                Target::Browser => continue_in_browser(&app, &pkce),
                Target::External => open_external(&app, &target),
                _ => {}
            }
        });
        false
    }
}

/// Google: the same sign-in (same check values) goes on in the browser,
/// straight to Google, since that's what the person just chose.
fn continue_in_browser(app: &AppHandle, pkce: &Pkce) {
    let url = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        inner.state.sign_in_where = Some("browser");
        account::authorize_url(pkce, false, Some("google"), &desktop.account.base_url)
    };
    close_sign_in(app);
    publish(app);
    if app.opener().open_url(&url, None::<&str>).is_err() && is_pending(app, pkce) {
        desktop(app).lock().pending = None;
        sign_in_ended(app, Some("browser"));
    }
}

/// Ends whichever sign-in UI is open: the app's window or the Mac's sheet.
pub fn close_sign_in(app: &AppHandle) {
    native::sign_in_sheet::cancel(app);
    let label = desktop(app).lock().sign_in_window.take();
    if let Some(window) = label.and_then(|label| app.get_webview_window(&label)) {
        let _ = window.close();
    }
}

pub fn cancel_sign_in(app: &AppHandle) {
    desktop(app).lock().stop_attempts();
    close_sign_in(app);
    sign_in_ended(app, None);
}

fn sign_in_ended(app: &AppHandle, error: Option<&'static str>) {
    {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        inner.state.busy = false;
        inner.state.sign_in_where = None;
        inner.state.error = error;
        inner.state.error_message = None;
    }
    publish(app);
}

/// A sign-in answer: from the app's own window, the Mac's sheet, or the
/// computer handing the app its link (after Google in the browser).
pub fn receive_link(app: &AppHandle, link: String) {
    let shared_app = account::store_listing(&link);
    {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        if !inner.ready {
            inner.pending_links.push(link);
            return;
        }
        if shared_app.is_some() {
            inner.state.shared_app = shared_app.clone();
            inner.state.shared_app_asks = false;
        }
    }
    let app = app.clone();
    if shared_app.is_some() {
        tauri::async_runtime::spawn(async move { open_shared_app(&app).await });
        return;
    }
    tauri::async_runtime::spawn(async move { finish_sign_in(&app, link).await });
}

async fn finish_sign_in(app: &AppHandle, link: String) {
    let Some(pkce) = desktop(app).lock().pending.clone() else { return show_window(app) };
    let code = match account::parse_callback(&link, &pkce.state) {
        Ok(code) => Ok(code),
        // Not the answer to this sign-in: its window stays open.
        Err(AccountError::Invalid) => return,
        Err(error) => Err(if error == AccountError::Denied { "denied" } else { "signin" }),
    };
    let epoch = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        let Some(epoch) = inner.claim_answer(&pkce) else { return };
        inner.state.sign_in_where = None;
        epoch
    };
    close_sign_in(app);
    show_window(app);
    let code = match code {
        Ok(code) => code,
        Err(error) => return sign_in_ended(app, Some(error)),
    };
    let account = desktop(app).account.clone();
    let result = account.exchange(&code, &pkce.verifier, &device_name()).await;
    let saved = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        // Cancelled, signed out or signed in again meanwhile: this answer is
        // no longer wanted, and the session it made is ended, not kept.
        if inner.epoch != epoch {
            if let Ok(session) = result {
                tauri::async_runtime::spawn(async move {
                    let _ = account.revoke(&session.token).await;
                });
            }
            return;
        }
        result.and_then(|session| {
            inner
                .store
                .save_token(&session.token)
                .map_err(|message| AccountError::Server { code: "keychain".into(), message: Some(message) })?;
            inner.store.set("account", Some(&session.account));
            inner.state.account = Some(session.account);
            inner.state.screen = "workspaces";
            inner.state.workspaces = Vec::new();
            inner.state.busy = false;
            Ok(())
        })
    };
    match saved {
        Ok(()) => {
            publish(app);
            menu::rebuild(app);
            if desktop(app).lock().state.shared_app.is_some() {
                open_shared_app(app).await;
            } else {
                refresh_workspaces(app).await;
            }
        }
        Err(error) => {
            {
                let desktop = desktop(app);
                let mut inner = desktop.lock();
                inner.state.busy = false;
                inner.state.error = Some(if error == AccountError::Network { "network" } else { "signin" });
                inner.state.error_message = match error {
                    AccountError::Server { message, .. } => message,
                    _ => None,
                };
            }
            publish(app);
        }
    }
}

/// Signs this app out: the token is revoked, and the workspaces' web data cleared.
pub async fn sign_out(app: &AppHandle) {
    let token = desktop(app).lock().store.token();
    if let Some(token) = token {
        let account = desktop(app).account.clone();
        tauri::async_runtime::spawn(async move {
            let _ = account.revoke(&token).await;
        });
    }
    // Whoever signs in next didn't open the shared link.
    desktop(app).lock().state.shared_app = None;
    signed_out(app, None);
    // Every view of the app shares one store of web data (the sign-in window's is in memory).
    if let Some(launcher) = app.get_webview(LAUNCHER) {
        let _ = launcher.clear_all_browsing_data();
    }
}

pub fn signed_out(app: &AppHandle, reason: Option<&'static str>) {
    let shown = desktop(app).lock().end_session();
    put_away(app, shown);
    close_sign_in(app);
    {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        let shared_app = inner.state.shared_app.take();
        inner.state = LauncherState { screen: "start", error: reason, shared_app, ..Default::default() };
    }
    publish(app);
    menu::rebuild(app);
}

// ---- view menu actions ----

pub fn zoom(app: &AppHandle, change: Option<f64>) {
    let Some(view) = current_workspace_view(app) else { return };
    let scale = {
        let desktop = desktop(app);
        let mut inner = desktop.lock();
        inner.zoom = change.map_or(1.0, |factor| (inner.zoom * factor).clamp(0.3, 3.0));
        inner.zoom
    };
    let _ = view.set_zoom(scale);
}

// ---- talking to the start screen ----

/// What the start screen is shown: the stored state, with this computer's
/// workspaces filled in. Both its first read (launcher_state) and every push
/// (publish) use it, so the local list is there from the first frame.
pub fn launcher_view(app: &AppHandle) -> LauncherState {
    let mut state = desktop(app).lock().state.clone();
    if state.screen == "workspaces" {
        state.local_available = app.state::<local::Hosting>().available();
        state.wsl_setup = local::wsl_setup_view(app);
        state.linux_setup = local::linux_setup_view(app);
        state.local_sizes = local::size_bounds(app);
        state.local_drives = local::drive_choice(app);
        state.local = local::views(app);
        state.local_error = local::create_failed(app);
    }
    state
}

pub fn publish(app: &AppHandle) {
    let _ = app.emit_to(LAUNCHER, "state", launcher_view(app));
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoVault;

    impl crate::store::Vault for NoVault {
        fn load(&self) -> Option<String> {
            None
        }
        fn save(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn clear(&self) {}
    }

    fn inner() -> Inner {
        let dir = std::env::temp_dir().join("mobius-desktop-test-sign-in-attempts");
        Inner {
            store: Store::new(dir, Box::new(NoVault)),
            state: LauncherState::default(),
            current: None,
            pending: None,
            epoch: 0,
            opening: 0,
            sign_in_window: None,
            pending_links: Vec::new(),
            ready: true,
            zoom: 1.0,
        }
    }

    /// begin_sign_in, up to the window being built.
    fn begin(inner: &mut Inner) -> Pkce {
        let pkce = account::new_pkce();
        inner.start_attempt(pkce.clone());
        pkce
    }

    fn workspace(url: &str, kind: &str, status: &str) -> Workspace {
        Workspace { id: url.into(), name: "Möbius".into(), url: url.into(), status: status.into(), kind: kind.into() }
    }

    #[test]
    fn a_shared_app_opens_by_itself_only_where_there_is_no_choice() {
        use std::slice::from_ref;
        let own = workspace("https://own.example/", "owned", "running");
        let linked = workspace("https://home.example/", "linked", "running");
        let starting = workspace("https://new.example/", "owned", "starting");
        let shared = workspace("https://shared.example/", "shared", "running");
        let here = |running| ("m1".to_string(), running);
        let only = SharedAppPlace::Workspace(own.url.clone());
        assert_eq!(shared_app_place(&[own.clone(), shared.clone(), starting.clone()], &[]), only);
        assert_eq!(shared_app_place(from_ref(&own), &[here(false)]), only);
        assert_eq!(shared_app_place(from_ref(&shared), &[here(true)]), SharedAppPlace::HostedHere("m1".into()));
        assert_eq!(shared_app_place(&[own.clone(), linked], &[]), SharedAppPlace::Ask);
        assert_eq!(shared_app_place(&[own], &[here(true)]), SharedAppPlace::Ask);
        assert_eq!(shared_app_place(&[starting], &[]), SharedAppPlace::Ask);
        assert_eq!(shared_app_place(&[shared], &[]), SharedAppPlace::Nowhere);
        assert_eq!(shared_app_place(&[], &[]), SharedAppPlace::Nowhere);
    }

    #[test]
    fn a_shared_app_opens_in_the_next_workspace_of_your_own_once() {
        let mut inner = inner();
        let (own, shared, starting) = ("https://own.example/", "https://shared.example/", "https://new.example/");
        inner.state.workspaces = vec![
            workspace(own, "owned", "running"),
            workspace(shared, "shared", "running"),
            workspace(starting, "owned", "starting"),
        ];
        assert_eq!(inner.first_page(own), own);
        inner.state.shared_app = Some("pages".into());
        assert_eq!(inner.first_page(shared), shared);
        assert_eq!(inner.first_page(starting), starting);
        assert_eq!(inner.first_page(own), "https://own.example/shell/?app=store&intent=app%3Apages");
        assert_eq!(inner.first_page(own), own);
    }

    #[test]
    fn a_window_built_for_the_current_sign_in_is_tracked() {
        let mut inner = inner();
        let pkce = begin(&mut inner);
        assert!(inner.adopt_sign_in_window(&pkce, "sign-in-1"));
        assert_eq!(inner.sign_in_window.as_deref(), Some("sign-in-1"));
    }

    #[test]
    fn a_window_finished_after_cancel_is_not_tracked() {
        let mut inner = inner();
        let pkce = begin(&mut inner);
        // Cancel while the window is still being built: nothing to close yet.
        inner.pending = None;
        assert!(!inner.adopt_sign_in_window(&pkce, "sign-in-1"));
        assert_eq!(inner.sign_in_window, None);
    }

    #[test]
    fn a_late_window_does_not_replace_a_retry() {
        let mut inner = inner();
        let old = begin(&mut inner);
        inner.pending = None;
        let retry = begin(&mut inner);
        assert!(inner.adopt_sign_in_window(&retry, "sign-in-2"));
        // The cancelled attempt's window finishes last.
        assert!(!inner.adopt_sign_in_window(&old, "sign-in-1"));
        assert_eq!(inner.sign_in_window.as_deref(), Some("sign-in-2"));
        assert!(inner.is_attempt(&retry));
    }

    #[test]
    fn a_stale_build_failure_leaves_a_retry_running() {
        let mut inner = inner();
        let old = begin(&mut inner);
        inner.pending = None;
        let retry = begin(&mut inner);
        assert!(!inner.end_attempt(&old));
        assert!(inner.is_attempt(&retry));
        assert!(inner.end_attempt(&retry));
        assert!(inner.pending.is_none());
    }

    #[test]
    fn an_answer_is_claimed_once() {
        let mut inner = inner();
        let pkce = begin(&mut inner);
        assert!(inner.claim_answer(&pkce).is_some());
        // The same answer delivered twice exchanges its code only once.
        assert_eq!(inner.claim_answer(&pkce), None);
    }

    #[test]
    fn a_sign_in_answered_before_sign_out_is_not_saved_after_it() {
        let mut inner = inner();
        let pkce = begin(&mut inner);
        let epoch = inner.claim_answer(&pkce).unwrap();
        inner.stop_attempts();
        assert_ne!(inner.epoch, epoch);
    }

    fn shown(label: &str) -> Current {
        Current { origin: "http://127.0.0.1:41234".into(), label: label.into() }
    }

    #[test]
    fn a_pending_open_can_neither_show_nor_hand_over_a_pass_after_sign_out() {
        let mut inner = inner();
        // Signed out (signed_out's own step) while the pass was minted:
        // nothing is shown, and what was shown is handed back to close.
        inner.current = Some(shown("workspace-b"));
        let epoch = inner.begin_open(1);
        assert_eq!(inner.end_session(), Some(shown("workspace-b")));
        assert_eq!(inner.claim_open(1, epoch, shown("workspace-1")), Err(()));
        assert!(inner.current.is_none());

        // Signed out once it took the window, even before its view is in
        // place: Sign out takes that exact view to close, and its page (and
        // the pass it carries) never loads.
        let epoch = inner.begin_open(2);
        assert_eq!(inner.claim_open(2, epoch, shown("workspace-2")), Ok(None));
        assert!(inner.still_open("workspace-2", epoch));
        assert_eq!(inner.end_session(), Some(shown("workspace-2")));
        assert!(!inner.still_open("workspace-2", epoch));
        assert!(inner.store.token().is_none());

        // An open of the next session is unaffected.
        let epoch = inner.begin_open(3);
        assert_eq!(inner.claim_open(3, epoch, shown("workspace-3")), Ok(None));
        assert!(inner.still_open("workspace-3", epoch));
    }

    #[test]
    fn a_pending_open_leaves_the_shown_workspace_until_it_replaces_it() {
        let mut inner = inner();
        inner.current = Some(shown("workspace-b"));
        let older = inner.begin_open(1);
        // A newer open replaces it before it shows anything; B stays meanwhile.
        let newer = inner.begin_open(2);
        assert_eq!(inner.claim_open(1, older, shown("workspace-1")), Err(()));
        assert_eq!(inner.current.as_ref().map(|current| current.label.as_str()), Some("workspace-b"));
        // The newer one takes B's place, once.
        let replaced = inner.claim_open(2, newer, shown("workspace-2")).unwrap();
        assert_eq!(replaced.map(|current| current.label), Some("workspace-b".to_string()));
        assert_eq!(inner.claim_open(2, newer, shown("workspace-2")), Err(()));
        assert!(!inner.still_open("workspace-b", newer));

        // Choosing the workspace list withdraws an open still on its way.
        let epoch = inner.begin_open(3);
        inner.withdraw_opens();
        assert_eq!(inner.claim_open(3, epoch, shown("workspace-3")), Err(()));
        assert!(inner.still_open("workspace-2", newer));
    }

    #[test]
    fn a_sign_in_answered_before_a_retry_is_not_saved_after_it() {
        let mut inner = inner();
        let old = begin(&mut inner);
        let epoch = inner.claim_answer(&old).unwrap();
        let retry = begin(&mut inner);
        assert_ne!(inner.epoch, epoch);
        assert_eq!(inner.claim_answer(&retry), Some(inner.epoch));
    }

    #[test]
    fn a_workspace_list_from_before_sign_out_belongs_to_no_later_session() {
        let mut inner = inner();
        // refresh_workspaces notes the epoch before asking for the list.
        let epoch = inner.epoch;
        inner.stop_attempts();
        let pkce = begin(&mut inner);
        let new_session = inner.claim_answer(&pkce).unwrap();
        assert_ne!(new_session, epoch);
        assert_eq!(inner.epoch, new_session);
    }
}
