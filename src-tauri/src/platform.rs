//! Things Tauri can't do for the app, asked of each computer's own web
//! engine directly (WebKitGTK, WKWebView, WebView2), the way Tauri's engine
//! (wry) does them itself:
//! - a workspace's first page is mobius.you's sign-in hand-off, which reads a
//!   one-time code from a request header (never from the address), and Tauri
//!   sends no headers with a page load ([`load_with_headers`]);
//! - on Linux and the Mac, a rule for the page itself that frames don't
//!   trip ([`guard_main_frame`]; see links::NAVIGATIONS_INCLUDE_FRAMES);
//! - deciding a web permission by who asks for it, which Tauri's permission
//!   callback doesn't say ([`guard_permissions`]);
//! - on the Mac, noticing that a page closed its own window ([`on_page_close`]).

use std::collections::BTreeMap;

use tauri::{webview::PermissionKind, Url, Webview};

/// Decides whether the page itself may show this address; when not, it deals
/// with it (opens it in the browser, …) and the page stays where it was.
pub type Decide = Box<dyn Fn(&Url) -> bool + Send + 'static>;

/// Applies `decide` to the page's own responses (after any redirects), never
/// to its frames'. Windows needs none: its navigation check is the page's own.
pub fn guard_main_frame(view: &Webview, decide: Decide) {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let _ = view.with_webview(move |engine| guard(engine, decide));
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = (view, decide);
}

#[cfg(target_os = "linux")]
fn guard(engine: tauri::webview::PlatformWebview, decide: Decide) {
    use webkit2gtk::{
        glib::object::Cast, PolicyDecisionExt, PolicyDecisionType, ResponsePolicyDecision, ResponsePolicyDecisionExt,
        URIRequestExt, WebViewExt,
    };
    // Tauri's own handler only takes navigation decisions; responses come here.
    engine.inner().connect_decide_policy(move |_, decision, kind| {
        if kind != PolicyDecisionType::Response {
            return false;
        }
        let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else { return false };
        if !response.is_main_frame_main_resource() {
            return false;
        }
        let Some(url) = response.request().and_then(|request| request.uri()).and_then(|uri| Url::parse(&uri).ok())
        else {
            return false;
        };
        if decide(&url) {
            return false;
        }
        decision.ignore();
        true
    });
}

#[cfg(target_os = "macos")]
fn guard(engine: tauri::webview::PlatformWebview, decide: Decide) {
    use std::ffi::{c_char, c_void, CStr};

    type MngDecide = extern "C" fn(context: *mut c_void, url: *const c_char) -> bool;
    type MngRelease = extern "C" fn(context: *mut c_void);
    extern "C" {
        fn mng_install(view: *mut c_void, decide: MngDecide, release: MngRelease, context: *mut c_void);
    }
    extern "C" fn decide_url(context: *mut c_void, url: *const c_char) -> bool {
        // Safety: `context` is the Box made below, alive until `release_context`.
        let decide = unsafe { &*(context as *const Decide) };
        let text = unsafe { CStr::from_ptr(url) }.to_string_lossy();
        Url::parse(&text).map_or(true, |url| decide(&url))
    }
    extern "C" fn release_context(context: *mut c_void) {
        drop(unsafe { Box::from_raw(context as *mut Decide) });
    }
    let context = Box::into_raw(Box::new(decide)) as *mut c_void;
    // Safety: Tauri hands over its live WKWebView, on the main thread.
    unsafe { mng_install(engine.inner(), decide_url, release_context, context) };
}

/// Decides whether the site at this address may use this permission.
pub type Allow = Box<dyn Fn(PermissionKind, &Url) -> bool + Send + 'static>;

/// Answers every web permission request of `view` with `allow`, given the
/// asking site's address: the requesting frame's on the Mac and Windows. On
/// Linux, WebKitGTK says neither the frame nor its site, so there only
/// notifications are decided (by the page's address) and the rest refused.
/// Unasked kinds and unknown askers are refused.
pub fn guard_permissions(view: &Webview, allow: Allow) {
    let _ = view.with_webview(move |engine| permissions(engine, allow));
}

#[cfg(target_os = "linux")]
fn permissions(engine: tauri::webview::PlatformWebview, allow: Allow) {
    use webkit2gtk::{glib::object::ObjectExt, NotificationPermissionRequest, PermissionRequestExt, WebViewExt};
    // The tests can give the engine stand-in microphones and cameras, so a
    // request for them reaches this handler (see e2e/).
    if cfg!(debug_assertions) && std::env::var_os("MOBIUS_DESKTOP_FAKE_MEDIA").is_some() {
        use webkit2gtk::SettingsExt;
        if let Some(settings) = engine.inner().settings() {
            settings.set_enable_mock_capture_devices(true);
        }
    }
    // Tauri sets no handler of its own here (app.rs), so this one answers all.
    // WebKitGTK names no asker, only the page. Notifications are the one kind
    // WebKit itself never lets another site's frame ask for, so the page's
    // address decides them. Anything else (the microphone, the camera, …)
    // may come from such a frame the page let in (allow="microphone"), so
    // with no way to tell, it is refused.
    engine.inner().connect_permission_request(move |view, request| {
        let page = view.uri().and_then(|uri| Url::parse(&uri).ok());
        if request.is::<NotificationPermissionRequest>()
            && page.is_some_and(|page| allow(PermissionKind::Notifications, &page))
        {
            request.allow();
        } else {
            request.deny();
        }
        true
    });
}

#[cfg(target_os = "macos")]
fn permissions(engine: tauri::webview::PlatformWebview, allow: Allow) {
    use std::ffi::{c_char, c_int, c_void, CStr};

    type MpgAllow = extern "C" fn(context: *mut c_void, kind: c_int, requester: *const c_char) -> bool;
    type MpgRelease = extern "C" fn(context: *mut c_void);
    extern "C" {
        fn mpg_install(view: *mut c_void, allow: MpgAllow, release: MpgRelease, context: *mut c_void);
    }
    extern "C" fn allow_request(context: *mut c_void, kind: c_int, requester: *const c_char) -> bool {
        // Safety: `context` is the Box made below, alive until `release_context`.
        let allow = unsafe { &*(context as *const Allow) };
        let kind = match kind {
            0 => PermissionKind::Microphone,
            1 => PermissionKind::Camera,
            _ => return false,
        };
        let text = unsafe { CStr::from_ptr(requester) }.to_string_lossy();
        Url::parse(&text).is_ok_and(|requester| allow(kind, &requester))
    }
    extern "C" fn release_context(context: *mut c_void) {
        drop(unsafe { Box::from_raw(context as *mut Allow) });
    }
    let context = Box::into_raw(Box::new(allow)) as *mut c_void;
    // Safety: Tauri hands over its live WKWebView, on the main thread.
    unsafe { mpg_install(engine.inner(), allow_request, release_context, context) };
}

#[cfg(windows)]
fn permissions(engine: tauri::webview::PlatformWebview, allow: Allow) {
    use webview2_com::{
        take_pwstr,
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
            COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ, COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE,
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
            COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DENY,
        },
        PermissionRequestedEventHandler,
    };
    use windows_core::PWSTR;
    // Safety: Tauri hands over its live WebView2 controller, on the UI thread.
    unsafe {
        let Ok(core) = engine.controller().CoreWebView2() else { return };
        // Tauri sets no handler of its own here (app.rs), so this one answers
        // all, frames' requests included: `Uri` is the asking frame's site.
        let handler = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            args.PermissionKind(&mut kind)?;
            let kind = match kind {
                COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => PermissionKind::Microphone,
                COREWEBVIEW2_PERMISSION_KIND_CAMERA => PermissionKind::Camera,
                COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => PermissionKind::Notifications,
                COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => PermissionKind::ClipboardRead,
                COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE => PermissionKind::FileSystemAccess,
                _ => PermissionKind::Other,
            };
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let requester = take_pwstr(uri);
            let allowed = Url::parse(&requester).is_ok_and(|requester| allow(kind, &requester));
            args.SetState(if allowed {
                COREWEBVIEW2_PERMISSION_STATE_ALLOW
            } else {
                COREWEBVIEW2_PERMISSION_STATE_DENY
            })
        }));
        let mut token = 0;
        let _ = core.add_PermissionRequested(&handler, &mut token);
    }
}

/// Runs `closed` when the page of `view` closes its own window, which on a Mac
/// nothing else acts on. Linux's and Windows' engines deal with it themselves.
pub fn on_page_close(view: &Webview, closed: impl Fn() + Send + 'static) {
    #[cfg(target_os = "macos")]
    let _ = view.with_webview(move |engine| page_close(engine, Box::new(closed)));
    #[cfg(not(target_os = "macos"))]
    let _ = (view, closed);
}

#[cfg(target_os = "macos")]
type Closed = Box<dyn Fn() + Send + 'static>;

#[cfg(target_os = "macos")]
fn page_close(engine: tauri::webview::PlatformWebview, closed: Closed) {
    use std::ffi::c_void;

    type McgCall = extern "C" fn(context: *mut c_void);
    extern "C" {
        fn mcg_install(view: *mut c_void, closed: McgCall, release: McgCall, context: *mut c_void);
    }
    extern "C" fn page_closed(context: *mut c_void) {
        // Safety: `context` is the Box made below, alive until `release_context`.
        let closed = unsafe { &*(context as *const Closed) };
        closed();
    }
    extern "C" fn release_context(context: *mut c_void) {
        drop(unsafe { Box::from_raw(context as *mut Closed) });
    }
    let context = Box::into_raw(Box::new(closed)) as *mut c_void;
    // Safety: Tauri hands over its live WKWebView, on the main thread.
    unsafe { mcg_install(engine.inner(), page_closed, release_context, context) };
}

pub fn load_with_headers(view: &Webview, url: String, headers: BTreeMap<String, String>) {
    if headers.is_empty() {
        return navigate(view, &url);
    }
    let fallback = view.clone();
    let fallback_url = url.clone();
    if view.with_webview(move |engine| load(engine, url, headers)).is_err() {
        navigate(&fallback, &fallback_url);
    }
}

fn navigate(view: &Webview, url: &str) {
    if let Ok(url) = Url::parse(url) {
        let _ = view.navigate(url);
    }
}

#[cfg(target_os = "linux")]
fn load(engine: tauri::webview::PlatformWebview, url: String, headers: BTreeMap<String, String>) {
    use webkit2gtk::{URIRequest, URIRequestExt, WebViewExt};
    let request = URIRequest::new(&url);
    if let Some(request_headers) = request.http_headers() {
        for (name, value) in &headers {
            request_headers.append(name, value);
        }
    }
    engine.inner().load_request(&request);
}

#[cfg(target_os = "macos")]
fn load(engine: tauri::webview::PlatformWebview, url: String, headers: BTreeMap<String, String>) {
    use objc2_foundation::{NSMutableURLRequest, NSString, NSURL};
    use objc2_web_kit::WKWebView;
    // Safety: Tauri hands over its live WKWebView, on the main thread.
    unsafe {
        let view: &WKWebView = &*engine.inner().cast();
        let Some(address) = NSURL::URLWithString(&NSString::from_str(&url)) else { return };
        let request = NSMutableURLRequest::requestWithURL(&address);
        for (name, value) in &headers {
            request.addValue_forHTTPHeaderField(&NSString::from_str(value), &NSString::from_str(name));
        }
        view.loadRequest(&request);
    }
}

#[cfg(windows)]
fn load(engine: tauri::webview::PlatformWebview, url: String, headers: BTreeMap<String, String>) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Environment9, ICoreWebView2_10};
    use windows_core::{Interface, HSTRING};
    let lines: String = headers.iter().map(|(name, value)| format!("{name}: {value}\r\n")).collect();
    // Safety: Tauri hands over its live WebView2 controller and environment, on the UI thread.
    unsafe {
        let Ok(core) = engine.controller().CoreWebView2() else { return };
        let Ok(environment) = engine.environment().cast::<ICoreWebView2Environment9>() else { return };
        let Ok(request) = environment.CreateWebResourceRequest(
            &HSTRING::from(url),
            &HSTRING::from("GET"),
            None,
            &HSTRING::from(lines),
        ) else {
            return;
        };
        if let Ok(core) = core.cast::<ICoreWebView2_10>() {
            let _ = core.NavigateWithWebResourceRequest(&request);
        }
    }
}
