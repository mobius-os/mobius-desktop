//! The app's menu: File, Edit, View, Workspace (Cmd/Ctrl+1–9) and Window.
//! Rebuilt whenever the sign-in or the open workspace changes.

use std::sync::Mutex;

use tauri::{
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu},
    AppHandle, Manager, Wry,
};

use crate::{account, app};

const MAC: bool = cfg!(target_os = "macos");

/// What the menu last showed; it is rebuilt only when that changes.
static SHOWN: Mutex<Option<String>> = Mutex::new(None);

pub fn rebuild(app: &AppHandle) {
    let shows = {
        let desktop = app::desktop(app);
        let inner = desktop.lock();
        let names: Vec<&str> = inner.state.workspaces.iter().take(9).map(|item| item.name.as_str()).collect();
        format!("{}|{:?}|{:?}", inner.state.screen, inner.current.as_ref().map(|current| &current.origin), names)
    };
    {
        let mut shown = SHOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if shown.as_deref() == Some(shows.as_str()) {
            return;
        }
        *shown = Some(shows);
    }
    match build(app) {
        Ok(menu) => {
            let _ = app.set_menu(menu);
        }
        Err(error) => eprintln!("Couldn't build the menu: {error}"),
    }
}

fn item(
    app: &AppHandle,
    id: &str,
    label: &str,
    enabled: bool,
    accelerator: Option<&str>,
) -> tauri::Result<MenuItem<Wry>> {
    MenuItem::with_id(app, id, label, enabled, accelerator)
}

fn build(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let (signed_in, workspaces, current_origin) = {
        let desktop = app::desktop(app);
        let inner = desktop.lock();
        (
            inner.state.screen == "workspaces",
            inner.state.workspaces.clone(),
            inner.current.as_ref().map(|current| current.origin.clone()),
        )
    };
    let open = current_origin.is_some();
    let separator = || PredefinedMenuItem::separator(app);

    let menu = Menu::new(app)?;
    if MAC {
        let about = PredefinedMenuItem::about(app, Some("About Möbius"), None)?;
        menu.append(&Submenu::with_items(
            app,
            "Möbius",
            true,
            &[
                &about,
                &separator()?,
                &PredefinedMenuItem::services(app, None)?,
                &separator()?,
                &PredefinedMenuItem::hide(app, None)?,
                &PredefinedMenuItem::hide_others(app, None)?,
                &PredefinedMenuItem::show_all(app, None)?,
                &separator()?,
                &PredefinedMenuItem::quit(app, None)?,
            ],
        )?)?;
    }

    let last_file_item =
        if MAC { PredefinedMenuItem::close_window(app, None)? } else { PredefinedMenuItem::quit(app, None)? };
    menu.append(&Submenu::with_items(
        app,
        if MAC { "File" } else { "&File" },
        true,
        &[
            &item(app, "all-workspaces", "All workspaces", signed_in, Some("CmdOrCtrl+Shift+O"))?,
            &separator()?,
            &item(app, "sign-out", "Sign out", signed_in, None)?,
            &separator()?,
            &last_file_item,
        ],
    )?)?;

    menu.append(&Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &separator()?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?)?;

    menu.append(&Submenu::with_items(
        app,
        "View",
        true,
        &[
            &item(app, "reload", "Reload", open, Some("CmdOrCtrl+R"))?,
            &item(app, "back", "Back", open, Some(if MAC { "Cmd+[" } else { "Alt+Left" }))?,
            &item(app, "forward", "Forward", open, Some(if MAC { "Cmd+]" } else { "Alt+Right" }))?,
            &separator()?,
            &item(app, "zoom-reset", "Actual size", open, Some("CmdOrCtrl+0"))?,
            &item(app, "zoom-in", "Zoom in", open, Some("CmdOrCtrl+="))?,
            &item(app, "zoom-out", "Zoom out", open, Some("CmdOrCtrl+-"))?,
            &separator()?,
            &item(app, "fullscreen", "Toggle full screen", true, Some(if MAC { "Ctrl+Cmd+F" } else { "F11" }))?,
            &item(app, "devtools", "Developer tools", true, Some(if MAC { "Alt+Cmd+I" } else { "Ctrl+Shift+I" }))?,
        ],
    )?)?;

    let workspace_menu = Submenu::new(app, "Workspace", true)?;
    if signed_in && !workspaces.is_empty() {
        for (index, workspace) in workspaces.iter().take(9).enumerate() {
            let checked = current_origin.is_some() && account::workspace_origin(&workspace.url) == current_origin;
            let accelerator = format!("CmdOrCtrl+{}", index + 1);
            workspace_menu.append(&CheckMenuItem::with_id(
                app,
                format!("workspace:{index}"),
                &workspace.name,
                true,
                checked,
                Some(accelerator.as_str()),
            )?)?;
        }
    } else {
        workspace_menu.append(&item(app, "no-workspaces", "No workspaces", false, None)?)?;
    }
    menu.append(&workspace_menu)?;

    menu.append(&Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
            &separator()?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?)?;
    Ok(menu)
}

pub fn handle(app: &AppHandle, event: MenuEvent) {
    let id = event.id().as_ref();
    let view = app::current_workspace_view(app);
    match id {
        "all-workspaces" => app::show_workspace_list(app),
        "sign-out" => confirm_sign_out(app),
        "reload" => {
            if let Some(view) = view {
                let _ = view.reload();
            }
        }
        "back" => {
            if let Some(view) = view {
                let _ = view.eval("history.back()");
            }
        }
        "forward" => {
            if let Some(view) = view {
                let _ = view.eval("history.forward()");
            }
        }
        "zoom-reset" => app::zoom(app, None),
        "zoom-in" => app::zoom(app, Some(1.1)),
        "zoom-out" => app::zoom(app, Some(1.0 / 1.1)),
        "fullscreen" => {
            if let Some(window) = app.get_window(app::MAIN_WINDOW) {
                let full = window.is_fullscreen().unwrap_or(false);
                let _ = window.set_fullscreen(!full);
            }
        }
        "devtools" => {
            if let Some(view) = view.or_else(|| app.get_webview(app::LAUNCHER)) {
                if view.is_devtools_open() {
                    view.close_devtools();
                } else {
                    view.open_devtools();
                }
            }
        }
        _ => {
            if let Some(index) = id.strip_prefix("workspace:").and_then(|index| index.parse::<usize>().ok()) {
                let url = app::desktop(app).lock().state.workspaces.get(index).map(|item| item.url.clone());
                if let Some(url) = url {
                    app::spawn_open_workspace(app, url);
                }
                // A check item ticks itself when clicked; the rebuilt menu shows the truth.
                *SHOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                rebuild(app);
            }
        }
    }
}

fn confirm_sign_out(app: &AppHandle) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let handle = app.clone();
    let mut dialog = app
        .dialog()
        .message("Your workspaces stay as they are. You can sign in again any time.")
        .title("Sign out of Möbius on this computer?")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom("Sign out".into(), "Cancel".into()));
    if let Some(window) = app.get_window(app::MAIN_WINDOW) {
        dialog = dialog.parent(&window);
    }
    dialog.show(move |confirmed| {
        if confirmed {
            tauri::async_runtime::spawn(async move { app::sign_out(&handle).await });
        }
    });
}
