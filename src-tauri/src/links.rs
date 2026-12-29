//! Where a link goes. The workspace and mobius.you (its sign-in) stay in the
//! app; other web pages and app links (mailto:, …) open in the computer's own
//! browser or app; anything else is refused.

use url::Url;

const MOBIUS_HOSTS: [&str; 2] = ["mobius.you", "www.mobius.you"];
const EXTERNAL_SCHEMES: [&str; 5] = ["http", "https", "mailto", "tel", "sms"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Stays in this webview.
    Stay,
    /// Opens in a small window of the app (pop-ups only).
    Child,
    /// Opens in the computer's own browser or app.
    External,
    /// The sign-in's answer, caught by the app.
    Callback,
    /// Google's sign-in, which refuses to run inside apps: the sign-in continues in the browser.
    Browser,
    /// Refused.
    Block,
}

fn is_external_scheme(url: &Url) -> bool {
    EXTERNAL_SCHEMES.contains(&url.scheme())
}

pub fn is_mobius_account_page(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some_and(|host| MOBIUS_HOSTS.contains(&host))
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// A top-level navigation of the workspace view. `account_origin` is
/// mobius.you, or a stand-in during development: the first page of a
/// workspace is mobius.you's sign-in hand-off.
pub fn navigation_target(url: &Url, workspace_origin: &str, account_origin: &str) -> Target {
    // The view starts out blank, before its first page.
    if url.as_str() == "about:blank" {
        return Target::Stay;
    }
    let here = origin(url);
    if here == workspace_origin || here == account_origin || is_mobius_account_page(url) {
        return Target::Stay;
    }
    if is_external_scheme(url) {
        Target::External
    } else {
        Target::Block
    }
}

/// Whether this computer's web engine reports frames' navigations to the app
/// too. Windows' doesn't (only the page itself). Linux's and the Mac's do, and
/// can't tell a frame from the page itself, so there a navigation check only
/// handles what is never a web page ([`any_frame_target`]); the page's own
/// rule ([`navigation_target`], [`sign_in_target`]) is applied when its
/// response arrives, where they can (platform.rs `guard_main_frame`).
pub const NAVIGATIONS_INCLUDE_FRAMES: bool = cfg!(not(windows));

/// A navigation that may be a frame's (a mini-app, a video, a sign-in
/// widget): frames load whatever they load, except the computer's files; app
/// links (mailto:, …) open in their app; the sign-in's answer is caught.
pub fn any_frame_target(url: &Url, callback_scheme: &str) -> Target {
    match url.scheme() {
        scheme if scheme == callback_scheme => Target::Callback,
        "mailto" | "tel" | "sms" => Target::External,
        "file" => Target::Block,
        _ => Target::Stay,
    }
}

/// A page the workspace opens in a new window. A blank window stays in the
/// app: integrations open one first and then send it to a provider's
/// sign-in, which must come back to the page that opened it. So does a page
/// of the workspace itself.
pub fn popup_target(url: &Url, workspace_origin: &str) -> Target {
    if url.as_str() == "about:blank" || origin(url) == workspace_origin {
        return Target::Child;
    }
    if is_external_scheme(url) {
        Target::External
    } else {
        Target::Block
    }
}

/// Whether a request for a web permission (the microphone, notifications, …)
/// comes from the open workspace itself. `requester` is the address of the
/// site asking: another site's frame inside the workspace, mobius.you and a
/// blank page never may.
pub fn is_workspace_requester(requester: &Url, workspace_origin: &str) -> bool {
    origin(requester) == workspace_origin
}

/// A navigation of the start screen: only the app's own page. Under `tauri dev`
/// the CLI serves that page itself, from `dev_origin`; a release has none.
pub fn launcher_navigation_allowed(url: &Url, dev_origin: Option<&str>) -> bool {
    url.scheme() == "tauri"
        || url.host_str() == Some("tauri.localhost")
        || dev_origin.is_some_and(|dev_origin| origin(url) == dev_origin)
}

/// A navigation of a pop-up window the workspace opened: anywhere a
/// provider's sign-in needs, but only on the web.
pub fn popup_navigation_allowed(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") || url.as_str() == "about:blank"
}

/// A provider's sign-in that a workspace's blank pop-up is sent to, and that
/// must run in the computer's browser: it refuses, or breaks in, an app's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserSignIn {
    /// Ends with a code to paste in the workspace, which no longer needs the pop-up.
    Claude,
    /// Comes back to the workspace's server. Its page takes a closed pop-up
    /// for a cancelled sign-in, so the pop-up stays.
    Google,
}

/// Only sign-ins whose address carries all they need: the browser has none of
/// the app's cookies. Railway's starts on mobius.you, signed in here, so it stays.
pub fn browser_sign_in(url: &Url) -> Option<BrowserSignIn> {
    if url.scheme() != "https" {
        return None;
    }
    match url.host_str()? {
        "claude.com" | "claude.ai" => Some(BrowserSignIn::Claude),
        "accounts.google.com" => Some(BrowserSignIn::Google),
        _ => None,
    }
}

/// A navigation of the app's own sign-in window:
/// - `Callback`: the sign-in's answer (the app's own return link);
/// - `Browser`:  Google's sign-in, which refuses to run inside apps;
/// - `Stay`:     mobius.you itself and Apple's sign-in pages;
/// - `External`: any other web page (privacy policy links, GitHub, …);
/// - `Block`:    anything else.
pub fn sign_in_target(url: &Url, account_origin: &str, callback_scheme: &str) -> Target {
    if url.scheme() == callback_scheme {
        return Target::Callback;
    }
    let here = origin(url);
    if url.scheme() != "https" && here != account_origin {
        return if url.scheme() == "http" { Target::External } else { Target::Block };
    }
    if here == account_origin || is_mobius_account_page(url) {
        return Target::Stay;
    }
    let host = url.host_str().unwrap_or("");
    if host == "accounts.google.com" {
        return Target::Browser;
    }
    if host == "apple.com" || host.ends_with(".apple.com") {
        return Target::Stay;
    }
    Target::External
}

#[cfg(test)]
mod tests {
    use super::*;

    const WS: &str = "https://sam.mobius.you";
    const ACCOUNT: &str = "https://www.mobius.you";

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn workspace_navigation_stays_on_the_workspace_and_mobius_you() {
        assert_eq!(navigation_target(&url("https://sam.mobius.you/shell/?app=3"), WS, ACCOUNT), Target::Stay);
        assert_eq!(
            navigation_target(&url("https://www.mobius.you/app/v1/web-session/consume"), WS, ACCOUNT),
            Target::Stay
        );
        assert_eq!(navigation_target(&url("https://mobius.you/"), WS, ACCOUNT), Target::Stay);
        assert_eq!(navigation_target(&url("http://127.0.0.1:4000/consume"), WS, "http://127.0.0.1:4000"), Target::Stay);
        assert_eq!(navigation_target(&url("about:blank"), WS, ACCOUNT), Target::Stay);
    }

    #[test]
    fn workspace_navigation_sends_other_pages_out_and_refuses_the_rest() {
        assert_eq!(navigation_target(&url("https://github.com/mobius-os"), WS, ACCOUNT), Target::External);
        assert_eq!(navigation_target(&url("http://sam.mobius.you/"), WS, ACCOUNT), Target::External);
        assert_eq!(navigation_target(&url("mailto:a@b.c"), WS, ACCOUNT), Target::External);
        assert_eq!(navigation_target(&url("https://bob.mobius.you/"), WS, ACCOUNT), Target::External);
        assert_eq!(navigation_target(&url("file:///etc/passwd"), WS, ACCOUNT), Target::Block);
        assert_eq!(navigation_target(&url("javascript:alert(1)"), WS, ACCOUNT), Target::Block);
        assert_eq!(navigation_target(&url("you.mobius.desktop://auth/callback"), WS, ACCOUNT), Target::Block);
    }

    #[test]
    fn popups_keep_blank_and_workspace_windows_in_the_app() {
        assert_eq!(popup_target(&url("about:blank"), WS), Target::Child);
        assert_eq!(popup_target(&url("https://sam.mobius.you/apps/x/"), WS), Target::Child);
        assert_eq!(popup_target(&url("https://example.com/"), WS), Target::External);
        assert_eq!(popup_target(&url("tel:+38761000000"), WS), Target::External);
        assert_eq!(popup_target(&url("file:///tmp/x"), WS), Target::Block);
        assert!(popup_navigation_allowed(&url("https://accounts.google.com/o/oauth2")));
        assert!(!popup_navigation_allowed(&url("file:///tmp/x")));
    }

    #[test]
    fn popups_send_claude_and_google_sign_ins_to_the_browser() {
        let claude = Some(BrowserSignIn::Claude);
        assert_eq!(browser_sign_in(&url("https://claude.com/cai/oauth/authorize?code=true")), claude);
        assert_eq!(browser_sign_in(&url("https://claude.ai/oauth/authorize?code=true")), claude);
        assert_eq!(
            browser_sign_in(&url("https://accounts.google.com/o/oauth2/v2/auth?client_id=x")),
            Some(BrowserSignIn::Google)
        );
        for stays in [
            "https://www.mobius.you/railway/connect?popup=1",
            "https://sam.mobius.you/api/connectors/oauth/callback?code=c",
            "https://claude.com.example.com/cai/oauth/authorize",
            "http://claude.com/cai/oauth/authorize",
            "about:blank",
        ] {
            assert_eq!(browser_sign_in(&url(stays)), None, "{stays}");
        }
    }

    #[test]
    fn only_the_workspace_itself_may_use_web_permissions() {
        assert!(is_workspace_requester(&url("https://sam.mobius.you/"), WS));
        assert!(is_workspace_requester(&url("https://sam.mobius.you:443/apps/x/"), WS));
        // A site framed in the workspace, or one a pop-up went on to.
        assert!(!is_workspace_requester(&url("https://frame.example.com/"), WS));
        assert!(!is_workspace_requester(&url("https://bob.mobius.you/"), WS));
        assert!(!is_workspace_requester(&url("https://sam.mobius.you:8443/"), WS));
        assert!(!is_workspace_requester(&url("http://sam.mobius.you/"), WS));
        assert!(!is_workspace_requester(&url("https://www.mobius.you/"), WS));
        assert!(!is_workspace_requester(&url("about:blank"), WS));
        assert!(!is_workspace_requester(&url("data:text/html,x"), WS));
    }

    #[test]
    fn frames_load_anything_but_files_and_app_links() {
        let scheme = "you.mobius.desktop";
        assert_eq!(any_frame_target(&url("https://www.youtube.com/embed/x"), scheme), Target::Stay);
        assert_eq!(any_frame_target(&url("about:srcdoc"), scheme), Target::Stay);
        assert_eq!(any_frame_target(&url("blob:https://sam.mobius.you/1"), scheme), Target::Stay);
        assert_eq!(any_frame_target(&url("mailto:a@b.c"), scheme), Target::External);
        assert_eq!(any_frame_target(&url("file:///etc/passwd"), scheme), Target::Block);
        assert_eq!(any_frame_target(&url("you.mobius.desktop://auth/callback?code=1"), scheme), Target::Callback);
    }

    #[test]
    fn launcher_stays_on_the_app_page() {
        assert!(launcher_navigation_allowed(&url("tauri://localhost/index.html"), None));
        assert!(launcher_navigation_allowed(&url("http://tauri.localhost/index.html"), None));
        assert!(!launcher_navigation_allowed(&url("https://www.mobius.you/"), None));
        // `tauri dev`: the CLI's own server, and nothing else on the computer.
        assert!(!launcher_navigation_allowed(&url("http://127.0.0.1:1430/"), None));
        assert!(launcher_navigation_allowed(&url("http://127.0.0.1:1430/"), Some("http://127.0.0.1:1430")));
        assert!(!launcher_navigation_allowed(&url("http://127.0.0.1:4000/"), Some("http://127.0.0.1:1430")));
        assert!(!launcher_navigation_allowed(&url("https://www.mobius.you/"), Some("http://127.0.0.1:1430")));
    }

    #[test]
    fn sign_in_window_routes_each_page() {
        let scheme = "you.mobius.desktop";
        assert_eq!(
            sign_in_target(&url("you.mobius.desktop://auth/callback?code=1"), ACCOUNT, scheme),
            Target::Callback
        );
        assert_eq!(sign_in_target(&url("https://www.mobius.you/app/v1/signin"), ACCOUNT, scheme), Target::Stay);
        assert_eq!(
            sign_in_target(&url("http://127.0.0.1:4000/app/v1/signin"), "http://127.0.0.1:4000", scheme),
            Target::Stay
        );
        assert_eq!(
            sign_in_target(&url("https://accounts.google.com/o/oauth2/v2/auth"), ACCOUNT, scheme),
            Target::Browser
        );
        assert_eq!(sign_in_target(&url("https://appleid.apple.com/auth/authorize"), ACCOUNT, scheme), Target::Stay);
        assert_eq!(sign_in_target(&url("https://github.com/mobius-os"), ACCOUNT, scheme), Target::External);
        assert_eq!(sign_in_target(&url("http://example.com/"), ACCOUNT, scheme), Target::External);
        assert_eq!(sign_in_target(&url("file:///etc/hosts"), ACCOUNT, scheme), Target::Block);
        assert_eq!(sign_in_target(&url("https://evilapple.com/"), ACCOUNT, scheme), Target::External);
    }
}
