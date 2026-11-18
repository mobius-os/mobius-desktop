//! Two things Tauri can't do for the app, asked of each computer's own web
//! engine directly (WebKitGTK, WKWebView, WebView2), the way Tauri's engine
//! (wry) does them itself:
//! - a workspace's first page is mobius.you's sign-in hand-off, which reads a
//!   one-time code from a request header (never from the address), and Tauri
//!   sends no headers with a page load ([`load_with_headers`]);
//! - on Linux and the Mac, a rule for the page itself that frames don't
//!   trip ([`guard_main_frame`]; see links::NAVIGATIONS_INCLUDE_FRAMES).

use std::collections::BTreeMap;

use tauri::{Url, Webview};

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
