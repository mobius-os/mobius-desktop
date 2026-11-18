//! The Mac's own sign-in sheet and dictation (src/mac/*.m). Elsewhere neither
//! is available: the app uses its own sign-in window, and the chat's mic
//! button falls back to whatever the web engine offers.

/// The Mac's sign-in sheet (ASWebAuthenticationSession). It runs Safari's
/// engine outside the app, so Google accepts it (it refuses the app's own
/// windows), it fills in saved passwords and passkeys, and it hands the app's
/// return link straight back, without a browser tab.
pub mod sign_in_sheet {
    use tauri::AppHandle;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SheetError {
        /// Closed by the person, or by `cancel`.
        Cancelled,
        /// The sheet couldn't open at all.
        Start,
        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        Failed,
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub type Done = Box<dyn FnOnce(Result<String, SheetError>) + Send>;

    pub fn available() -> bool {
        cfg!(target_os = "macos")
    }

    #[cfg(target_os = "macos")]
    mod mac {
        use super::*;
        use std::ffi::{c_char, c_void, CStr, CString};
        use tauri::Manager;

        type MwaDone = extern "C" fn(context: *mut c_void, error: *const c_char, url: *const c_char);

        extern "C" {
            fn mwa_start(
                url: *const c_char,
                scheme: *const c_char,
                ephemeral: bool,
                window: *mut c_void,
                done: MwaDone,
                context: *mut c_void,
            ) -> bool;
            fn mwa_cancel();
        }

        extern "C" fn finished(context: *mut c_void, error: *const c_char, url: *const c_char) {
            // Safety: `context` is the Box made in `sign_in`, handed back exactly once.
            let done = unsafe { Box::from_raw(context as *mut Done) };
            let text = |value: *const c_char| {
                (!value.is_null()).then(|| unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned())
            };
            let result = match (text(error), text(url)) {
                (None, Some(url)) => Ok(url),
                (Some(error), _) if error == "cancelled" => Err(SheetError::Cancelled),
                _ => Err(SheetError::Failed),
            };
            done(result);
        }

        pub fn sign_in(app: &AppHandle, url: String, ephemeral: bool, done: Done) {
            let window = app
                .get_window(crate::app::MAIN_WINDOW)
                .and_then(|window| window.ns_window().ok())
                .map(|w| w as usize)
                .unwrap_or(0);
            let _ = app.run_on_main_thread(move || {
                let (Ok(url), Ok(scheme)) = (CString::new(url), CString::new(crate::account::AUTH_CALLBACK_SCHEME))
                else {
                    return done(Err(SheetError::Start));
                };
                let context = Box::into_raw(Box::new(done)) as *mut c_void;
                // Safety: called on the main thread; `finished` takes `context` back.
                let started = unsafe {
                    mwa_start(url.as_ptr(), scheme.as_ptr(), ephemeral, window as *mut c_void, finished, context)
                };
                if !started {
                    let done = unsafe { Box::from_raw(context as *mut Done) };
                    done(Err(SheetError::Start));
                }
            });
        }

        pub fn cancel(app: &AppHandle) {
            let _ = app.run_on_main_thread(|| unsafe { mwa_cancel() });
        }
    }

    /// Opens the sheet over the app's window; `done` gets the return link.
    /// `ephemeral` ignores Safari's saved sign-ins (another account).
    pub fn sign_in(
        app: &AppHandle,
        url: String,
        ephemeral: bool,
        done: impl FnOnce(Result<String, SheetError>) + Send + 'static,
    ) {
        #[cfg(target_os = "macos")]
        mac::sign_in(app, url, ephemeral, Box::new(done));
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (app, url, ephemeral);
            done(Err(SheetError::Start));
        }
    }

    pub fn cancel(app: &AppHandle) {
        #[cfg(target_os = "macos")]
        mac::cancel(app);
        #[cfg(not(target_os = "macos"))]
        let _ = app;
    }
}

/// Dictation for the workspace page's mic button, through the Mac's own
/// speech recognition. One session at a time, owned by one page. The page
/// names each session; every update carries that name, so the page can drop
/// updates from one it replaced. A session ends when the page stops it,
/// starts another, loads a new page or goes away.
pub mod dictation {
    use std::sync::{Mutex, OnceLock};

    use serde_json::json;
    use tauri::{AppHandle, Manager};

    struct Owner {
        label: String,
        session: i64,
    }

    static APP: OnceLock<AppHandle> = OnceLock::new();
    static OWNER: Mutex<Option<Owner>> = Mutex::new(None);

    pub fn init(app: &AppHandle) {
        let _ = APP.set(app.clone());
    }

    fn owner() -> std::sync::MutexGuard<'static, Option<Owner>> {
        OWNER.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(target_os = "macos")]
    mod mac {
        use std::ffi::{c_char, CStr};

        pub type Listener = extern "C" fn(kind: *const c_char, value: *const c_char);

        extern "C" {
            pub fn md_available() -> bool;
            pub fn md_start(listener: Listener);
            pub fn md_stop();
        }

        pub extern "C" fn listener(kind: *const c_char, value: *const c_char) {
            let text = |value: *const c_char| {
                (!value.is_null()).then(|| unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned())
            };
            super::update(text(kind).unwrap_or_default(), text(value));
        }
    }

    pub fn available() -> bool {
        #[cfg(target_os = "macos")]
        {
            static AVAILABLE: OnceLock<bool> = OnceLock::new();
            *AVAILABLE.get_or_init(|| unsafe { mac::md_available() })
        }
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// An update from the Mac, on the main thread: to the page that owns the session.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn update(kind: String, value: Option<String>) {
        let mut owner = owner();
        let Some(current) = owner.as_ref() else { return };
        let message = match kind.as_str() {
            "text" => json!({ "session": current.session, "type": "text", "text": value.unwrap_or_default() }),
            "end" => json!({ "session": current.session, "type": "end", "error": value }),
            _ => return,
        };
        let label = current.label.clone();
        if kind == "end" {
            *owner = None;
        }
        drop(owner);
        if let Some(view) = APP.get().and_then(|app| app.get_webview(&label)) {
            let _ = view.eval(format!("window.__mobiusNativeDictation && window.__mobiusNativeDictation({message})"));
        }
    }

    /// Listens for the view `label`; updates go to its page.
    pub fn start(app: &AppHandle, label: String, session: i64) {
        *owner() = Some(Owner { label, session });
        #[cfg(target_os = "macos")]
        let _ = app.run_on_main_thread(|| unsafe { mac::md_start(mac::listener) });
        #[cfg(not(target_os = "macos"))]
        let _ = app;
    }

    /// Ends the session if `label` owns it.
    pub fn stop_for(label: &str) {
        let mut owner = owner();
        if owner.as_ref().is_none_or(|current| current.label != label) {
            return;
        }
        *owner = None;
        drop(owner);
        #[cfg(target_os = "macos")]
        if let Some(app) = APP.get() {
            let _ = app.run_on_main_thread(|| unsafe { mac::md_stop() });
        }
    }
}
