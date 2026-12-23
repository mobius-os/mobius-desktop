//! Möbius for Mac, Windows and Linux. See app.rs for how it works.

pub mod account;
mod app;
pub mod links;
mod local;
mod menu;
mod native;
mod platform;
pub mod store;

#[cfg(target_os = "macos")]
use tauri::RunEvent;
use tauri::{AppHandle, Manager, Webview};
use tauri_plugin_deep_link::DeepLinkExt;

use crate::app::{desktop, LAUNCHER};

// ---- the start screen's commands (ui/desktop.js) ----

fn from_launcher(webview: &Webview) -> bool {
    webview.label() == LAUNCHER
}

#[tauri::command]
fn launcher_state(webview: Webview, app: AppHandle) -> Option<app::LauncherState> {
    from_launcher(&webview).then(|| app::launcher_view(&app))
}

/// Async so it runs off the main thread: it may open the sign-in window, and on
/// Windows a window built inside a synchronous command never finishes loading
/// and freezes the app (WebView2 waits for the main thread this would block).
#[tauri::command]
async fn launcher_sign_in(webview: Webview, app: AppHandle, force_login: bool) {
    if from_launcher(&webview) {
        app::begin_sign_in(&app, force_login);
    }
}

#[tauri::command]
fn launcher_cancel_sign_in(webview: Webview, app: AppHandle) {
    if from_launcher(&webview) {
        app::cancel_sign_in(&app);
    }
}

#[tauri::command]
fn launcher_open(webview: Webview, app: AppHandle, url: String) {
    let known = desktop(&app).lock().state.workspaces.iter().any(|item| item.url == url);
    if from_launcher(&webview) && known {
        app::spawn_open_workspace(&app, url);
    }
}

/// Creates a workspace hosted on this computer (local/mod.rs), at the size
/// chosen on the start screen. The size is held within what this computer can
/// give when the workspace is made, so out-of-range values are safe. On
/// Windows it goes on `drive`, which must still have room then (local::place_on).
#[tauri::command]
fn launcher_create_local(
    webview: Webview,
    app: AppHandle,
    name: String,
    cpus: u32,
    memory_gib: u32,
    disk_gib: u32,
    drive: Option<String>,
) {
    if from_launcher(&webview) && app.state::<local::Hosting>().available() {
        local::spawn_create(&app, name, local::machine::Size { cpus, memory_gib, disk_gib }, drive);
    }
}

/// Gives a workspace hosted on this computer a new size, chosen on the start
/// screen. It is held within what this computer can give or the workspace
/// already has, and its disk never shrinks. It changes only while the
/// workspace is still the size the form opened at (`from`), and a running one
/// is restarted only when the form said so (`restart`; local::resize).
#[tauri::command]
fn launcher_resize_local(
    webview: Webview,
    app: AppHandle,
    id: String,
    size: local::machine::Size,
    from: local::machine::Size,
    restart: bool,
) {
    if from_launcher(&webview) && app.state::<local::Hosting>().available() {
        local::spawn_resize(&app, id, local::ResizeRequest { size, from, restart });
    }
}

/// Opens, starts, stops or deletes a workspace hosted on this computer.
/// Delete asks first, in a dialog of the app's own.
#[tauri::command]
fn launcher_local(webview: Webview, app: AppHandle, id: String, action: String) {
    if !from_launcher(&webview) {
        return;
    }
    match action.as_str() {
        "open" => local::open(&app, &id),
        "start" => local::spawn_start(&app, id, false),
        "stop" => local::spawn_stop(&app, id),
        "delete" => local::confirm_delete(&app, id),
        "copy-setup-code" => local::copy_setup_code(&app, &id),
        "check-setup" => local::spawn_refresh(&app),
        _ => {}
    }
}

/// The WSL setup on the start screen's On this computer section (local::setup):
/// "check" this PC again, "install" (or finish) with workspaces on `drive`,
/// "remove" WSL to start over (asked first), "restart-windows", "reopen" the
/// app once WSL is ready, and "check-space" to measure the drives again.
#[tauri::command]
fn launcher_wsl(webview: Webview, app: AppHandle, action: String, drive: Option<String>) {
    if !from_launcher(&webview) {
        return;
    }
    match action.as_str() {
        "check" => local::spawn_check_wsl(&app),
        "install" => local::spawn_install_wsl(&app, drive),
        "remove" => local::confirm_remove_wsl(&app),
        "restart-windows" => local::spawn_restart_for_wsl(&app),
        "reopen" => local::reopen_for_wsl(&app),
        "check-space" => local::recheck_space(&app),
        _ => {}
    }
}

/// Linux's setup on the same section (local::linux): "check" this computer
/// again, or "install" what it lacks.
#[tauri::command]
fn launcher_linux_setup(webview: Webview, app: AppHandle, action: String) {
    if !from_launcher(&webview) {
        return;
    }
    match action.as_str() {
        "check" => local::spawn_check_linux(&app),
        "install" => local::spawn_set_up_linux(&app),
        _ => {}
    }
}

#[tauri::command]
fn launcher_refresh(webview: Webview, app: AppHandle) {
    let listing = {
        let desktop = desktop(&app);
        let inner = desktop.lock();
        inner.current.is_none() && inner.state.screen == "workspaces"
    };
    if from_launcher(&webview) && listing {
        app::spawn_refresh(&app);
        local::spawn_refresh(&app);
    }
}

#[tauri::command]
async fn launcher_sign_out(webview: Webview, app: AppHandle) -> Result<(), ()> {
    if from_launcher(&webview) {
        app::sign_out(&app).await;
    }
    Ok(())
}

#[tauri::command]
fn launcher_open_website(webview: Webview, app: AppHandle) {
    use tauri_plugin_opener::OpenerExt;
    if from_launcher(&webview) {
        let _ = app.opener().open_url(account::MOBIUS_BASE_URL, None::<&str>);
    }
}

// ---- the open workspace's commands (workspace-bridge.js) ----

/// Only the open workspace's own view, on the workspace's own address.
fn from_workspace(webview: &Webview, app: &AppHandle) -> Result<(), String> {
    let current = desktop(app).lock().current.clone();
    let origin = webview.url().ok().map(|url| url.origin().ascii_serialization());
    match current {
        Some(current) if current.label == webview.label() && origin.as_deref() == Some(current.origin.as_str()) => {
            Ok(())
        }
        _ => Err("not allowed".into()),
    }
}

/// The workspace ended its session: like the phone, the app signs out too and
/// shows its start screen. It answers first, so the page's call completes.
#[tauri::command]
fn native_sign_out(webview: Webview, app: AppHandle) -> Result<bool, String> {
    from_workspace(&webview, &app)?;
    tauri::async_runtime::spawn(async move { app::sign_out(&app).await });
    Ok(true)
}

/// Leaves the workspace for the workspace list, as All workspaces in the menu
/// does: the bridge offers it on the workspace's sign-in screen, which has no
/// way back of its own (workspace-bridge.js).
#[tauri::command]
fn native_show_workspace_list(webview: Webview, app: AppHandle) -> Result<bool, String> {
    from_workspace(&webview, &app)?;
    // This closes the very view that asked: do it after the call returns.
    let handle = app.clone();
    app.run_on_main_thread(move || app::show_workspace_list(&handle)).map_err(|error| error.to_string())?;
    Ok(true)
}

#[tauri::command]
fn native_start_dictation(webview: Webview, app: AppHandle, session: i64) -> Result<bool, String> {
    from_workspace(&webview, &app)?;
    if !native::dictation::available() {
        return Err("not allowed".into());
    }
    native::dictation::start(&app, webview.label().to_string(), session);
    Ok(true)
}

#[tauri::command]
fn native_stop_dictation(webview: Webview, app: AppHandle) -> Result<bool, String> {
    from_workspace(&webview, &app)?;
    native::dictation::stop_for(webview.label());
    Ok(true)
}

pub fn run() {
    let app = tauri::Builder::default()
        // One running copy, which receives the sign-in link.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| app::show_window(app)))
        .plugin(tauri_plugin_deep_link::init())
        // Opens pages in the computer's browser for the app's own Rust code only.
        // Its script for every page would catch links that open a new tab, then
        // ask for a command no page may use, and the click did nothing: such
        // links go through each view's on_new_window instead (app.rs).
        .plugin(tauri_plugin_opener::Builder::new().open_js_links_on_click(false).build())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            launcher_state,
            launcher_sign_in,
            launcher_cancel_sign_in,
            launcher_open,
            launcher_refresh,
            launcher_sign_out,
            launcher_open_website,
            launcher_create_local,
            launcher_resize_local,
            launcher_local,
            launcher_wsl,
            launcher_linux_setup,
            native_sign_out,
            native_show_workspace_list,
            native_start_dictation,
            native_stop_dictation,
        ])
        .on_menu_event(menu::handle)
        .setup(|app| {
            let handle = app.handle().clone();
            native::dictation::init(&handle);
            app.manage(app::Desktop::new(&handle));
            app.manage(local::Hosting::new(&handle));
            local::spawn_check_wsl(&handle);
            local::spawn_check_linux(&handle);
            // Installed builds register the link with the computer; this covers running from source.
            #[cfg(any(windows, target_os = "linux"))]
            let _ = app.deep_link().register_all();
            let links_app = handle.clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    if url.scheme() == account::AUTH_CALLBACK_SCHEME {
                        app::receive_link(&links_app, url.to_string());
                    }
                }
            });
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                for url in urls.into_iter().filter(|url| url.scheme() == account::AUTH_CALLBACK_SCHEME) {
                    app::receive_link(&handle, url.to_string());
                }
            }
            app::start(&handle);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while starting Möbius");

    app.run(|_app, _event| {
        // The Dock icon brings the window back.
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen { .. } = _event {
            app::show_window(_app);
        }
    });
}
