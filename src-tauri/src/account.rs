//! The mobius.you account API, the same one the Möbius phone app signs in with.
//!
//! Sign-in is OAuth with PKCE: the authorize page sends the browser back to
//! [`AUTH_REDIRECT_URI`] with a one-time code, which the app trades (with its
//! verifier) for an app token. The token lists the account's workspaces and
//! makes one-time web-session hand-offs, so a workspace opens already signed in.
//!
//! The app is its own client on mobius.you, `mobius-desktop`. Its return
//! address uses the app's own link scheme (its bundle id, registered on the
//! computer as a link the app handles), so it never collides with the phone
//! app's when both are installed on one Mac. It reports the computer's kind as
//! its device platform: `macos`, `windows` or `linux`.

use std::{collections::BTreeMap, time::Duration};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use url::Url;

pub const MOBIUS_BASE_URL: &str = "https://www.mobius.you";
pub const CLIENT_ID: &str = "mobius-desktop";
pub const AUTH_CALLBACK_SCHEME: &str = "you.mobius.desktop";
pub const AUTH_REDIRECT_URI: &str = "you.mobius.desktop://auth/callback";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The device platform mobius.you records for this computer.
pub fn device_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

/// How a call or a sign-in answer went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountError {
    /// The token is no longer valid: the app is signed out.
    Unauthorized,
    /// mobius.you couldn't be reached.
    Network,
    /// mobius.you answered with an error; `message` is shown when present.
    Server { code: String, message: Option<String> },
    /// The person backed out on mobius.you.
    Denied,
    /// A link that isn't the answer to this sign-in.
    Invalid,
}

impl AccountError {
    fn server(code: impl Into<String>) -> Self {
        AccountError::Server { code: code.into(), message: None }
    }
}

/// One sign-in: a PKCE verifier, its S256 challenge, and a state value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

fn random_text(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).expect("the computer has no random source");
    URL_SAFE_NO_PAD.encode(buffer)
}

pub fn new_pkce() -> Pkce {
    let verifier = random_text(48);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    Pkce { verifier, challenge, state: random_text(24) }
}

/// The authorize page. `provider` ("google", "apple" or "email") skips
/// mobius.you's choices and goes straight to that sign-in.
pub fn authorize_url(pkce: &Pkce, force_login: bool, provider: Option<&str>, base_url: &str) -> String {
    let mut url = Url::parse(base_url).and_then(|base| base.join("/app/v1/authorize")).expect("valid base url");
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", CLIENT_ID)
            .append_pair("redirect_uri", AUTH_REDIRECT_URI)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &pkce.state);
        if force_login {
            query.append_pair("prompt", "login");
        }
        if let Some(provider) = provider {
            query.append_pair("provider", provider);
        }
    }
    url.into()
}

fn constant_time_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Reads the authorize page's redirect and returns its code. `Denied` when the
/// person backed out; `Invalid` for a link that isn't the answer to this
/// sign-in (wrong address or state).
pub fn parse_callback(link: &str, expected_state: &str) -> Result<String, AccountError> {
    let url = Url::parse(link).map_err(|_| AccountError::Invalid)?;
    let address = format!("{}://{}{}", url.scheme(), url.host_str().unwrap_or(""), url.path());
    if address != AUTH_REDIRECT_URI {
        return Err(AccountError::Invalid);
    }
    let param = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    match param("state") {
        Some(state) if !expected_state.is_empty() && constant_time_equal(&state, expected_state) => {}
        _ => return Err(AccountError::Invalid),
    }
    if let Some(error) = param("error") {
        return Err(if error == "access_denied" { AccountError::Denied } else { AccountError::server(error) });
    }
    param("code").filter(|code| !code.is_empty()).ok_or(AccountError::Invalid)
}

/// The App Store listing named by a mobius.you shared link's "Open in the
/// desktop app" (`you.mobius.desktop://store/<listing>`), or None for any
/// other link. Any page can open such a link, so only a listing's id passes.
pub fn store_listing(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != AUTH_CALLBACK_SCHEME || url.host_str() != Some("store") {
        return None;
    }
    let listing = url.path().strip_prefix('/')?;
    let id = listing.strip_prefix("community:").unwrap_or(listing);
    let valid = id.len() <= 100
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    valid.then(|| listing.to_string())
}

/// The listing's App Store page in a workspace.
pub fn store_page(workspace_url: &str, listing: &str) -> String {
    let Ok(mut url) = Url::parse(workspace_url).and_then(|url| url.join("/shell/")) else {
        return workspace_url.to_string();
    };
    url.query_pairs_mut().append_pair("app", "store").append_pair("intent", &format!("app:{listing}"));
    url.into()
}

/// `https://host[:port]` of a workspace address, or None when it isn't https.
pub fn workspace_origin(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub email: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub url: String,
    pub status: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub token: String,
    pub account: Account,
}

/// The first page that opens a workspace signed in, and the headers it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSession {
    pub url: String,
    pub headers: BTreeMap<String, String>,
}

fn text(value: &Value, fallback: &str) -> String {
    match value {
        Value::String(text) if !text.is_empty() => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => fallback.to_string(),
    }
}

/// Reads the workspace list, keeping https addresses only.
pub fn parse_workspaces(data: &Value) -> Vec<Workspace> {
    let Some(list) = data.get("workspaces").and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .filter_map(|item| {
            let url = item.get("url")?.as_str()?;
            workspace_origin(url)?;
            Some(Workspace {
                id: text(item.get("id").unwrap_or(&Value::Null), url),
                name: text(item.get("name").unwrap_or(&Value::Null), "Möbius"),
                url: url.to_string(),
                status: text(item.get("status").unwrap_or(&Value::Null), "running"),
                kind: text(item.get("kind").unwrap_or(&Value::Null), "owned"),
            })
        })
        .collect()
}

#[derive(Clone)]
pub struct AccountService {
    pub base_url: String,
    client: reqwest::Client,
}

impl AccountService {
    pub fn new(base_url: &str) -> Self {
        let client = reqwest::Client::builder()
            // A redirect here means the wrong host: fail rather than follow it.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("http client");
        Self { base_url: base_url.trim_end_matches('/').to_string(), client }
    }

    async fn call(
        &self,
        path: &str,
        method: reqwest::Method,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, AccountError> {
        let mut request =
            self.client.request(method, format!("{}{}", self.base_url, path)).header("Accept", "application/json");
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|_| AccountError::Network)?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(AccountError::Unauthorized);
        }
        let data: Option<Value> = response.json().await.ok();
        if !status.is_success() {
            let field =
                |name: &str| data.as_ref().and_then(|d| d.get(name)).and_then(Value::as_str).map(str::to_string);
            return Err(AccountError::Server {
                code: field("error").unwrap_or_else(|| format!("http_{}", status.as_u16())),
                message: field("message"),
            });
        }
        match data {
            Some(data @ Value::Object(_)) => Ok(data),
            _ => Err(AccountError::server("invalid_response")),
        }
    }

    pub async fn exchange(&self, code: &str, verifier: &str, device_name: &str) -> Result<Session, AccountError> {
        let body = json!({
            "code": code,
            "code_verifier": verifier,
            "device": { "name": device_name, "platform": device_platform() },
            "grant_type": "authorization_code",
            "client_id": CLIENT_ID,
            "redirect_uri": AUTH_REDIRECT_URI,
        });
        let data = self.call("/app/v1/token", reqwest::Method::POST, None, Some(body)).await?;
        let token = data
            .get("token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| AccountError::server("invalid_response"))?;
        let account = data.get("account").cloned().unwrap_or(Value::Null);
        let field = |name: &str| text(account.get(name).unwrap_or(&Value::Null), "");
        Ok(Session {
            token: token.to_string(),
            account: Account { id: field("id"), email: field("email"), name: field("name") },
        })
    }

    pub async fn workspaces(&self, token: &str) -> Result<Vec<Workspace>, AccountError> {
        let data = self.call("/api/app/v1/workspaces", reqwest::Method::GET, Some(token), None).await?;
        Ok(parse_workspaces(&data))
    }

    pub async fn web_session(&self, token: &str, return_to: &str) -> Result<WebSession, AccountError> {
        let data = self
            .call("/app/v1/web-session", reqwest::Method::POST, Some(token), Some(json!({ "return_to": return_to })))
            .await?;
        parse_web_session(&data, &self.base_url)
    }

    pub async fn revoke(&self, token: &str) -> Result<(), AccountError> {
        self.call("/app/v1/revoke", reqwest::Method::POST, None, Some(json!({ "token": token }))).await.map(|_| ())
    }
}

/// The hand-off must open on mobius.you itself.
pub fn parse_web_session(data: &Value, base_url: &str) -> Result<WebSession, AccountError> {
    let url = data
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| url.starts_with(&format!("{base_url}/")))
        .ok_or_else(|| AccountError::server("invalid_response"))?;
    let headers = data
        .get("headers")
        .and_then(Value::as_object)
        .map(|headers| {
            headers.iter().filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string()))).collect()
        })
        .unwrap_or_default();
    Ok(WebSession { url: url.to_string(), headers })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_the_verifiers_s256() {
        let pkce = new_pkce();
        assert_eq!(pkce.verifier.len(), 64);
        assert_eq!(pkce.challenge, URL_SAFE_NO_PAD.encode(Sha256::digest(pkce.verifier.as_bytes())));
        assert_ne!(new_pkce().state, pkce.state);
    }

    #[test]
    fn authorize_url_names_the_desktop_client_and_its_return_link() {
        let pkce = Pkce { verifier: "v".into(), challenge: "c".into(), state: "s".into() };
        let url = Url::parse(&authorize_url(&pkce, true, Some("google"), MOBIUS_BASE_URL)).unwrap();
        assert_eq!(url.origin().ascii_serialization(), "https://www.mobius.you");
        assert_eq!(url.path(), "/app/v1/authorize");
        let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(query["client_id"], "mobius-desktop");
        assert_eq!(query["redirect_uri"], "you.mobius.desktop://auth/callback");
        assert_eq!(query["code_challenge"], "c");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["state"], "s");
        assert_eq!(query["prompt"], "login");
        assert_eq!(query["provider"], "google");
        let plain = authorize_url(&pkce, false, None, "http://127.0.0.1:9");
        assert!(plain.starts_with("http://127.0.0.1:9/app/v1/authorize?"));
        assert!(!plain.contains("prompt=") && !plain.contains("provider="));
    }

    #[test]
    fn callback_gives_the_code_only_for_this_sign_in() {
        let link = "you.mobius.desktop://auth/callback?code=abc&state=s1";
        assert_eq!(parse_callback(link, "s1"), Ok("abc".into()));
        assert_eq!(parse_callback(link, "s2"), Err(AccountError::Invalid));
        assert_eq!(parse_callback(link, ""), Err(AccountError::Invalid));
        assert_eq!(parse_callback("you.mobius.desktop://other?code=abc&state=s1", "s1"), Err(AccountError::Invalid));
        assert_eq!(
            parse_callback("you.mobius.app://auth/callback?code=abc&state=s1", "s1"),
            Err(AccountError::Invalid)
        );
        assert_eq!(parse_callback("you.mobius.desktop://auth/callback?state=s1", "s1"), Err(AccountError::Invalid));
        assert_eq!(parse_callback("not a link", "s1"), Err(AccountError::Invalid));
    }

    #[test]
    fn callback_errors_say_whether_the_person_backed_out() {
        assert_eq!(
            parse_callback("you.mobius.desktop://auth/callback?error=access_denied&state=s", "s"),
            Err(AccountError::Denied)
        );
        assert_eq!(
            parse_callback("you.mobius.desktop://auth/callback?error=server_error&state=s", "s"),
            Err(AccountError::Server { code: "server_error".into(), message: None })
        );
    }

    #[test]
    fn a_shared_app_link_names_a_listing_and_nothing_else() {
        let listing = |id: &str| store_listing(&format!("you.mobius.desktop://store/{id}"));
        assert_eq!(listing("community:app_49ad11").as_deref(), Some("community:app_49ad11"));
        assert_eq!(listing("pages").as_deref(), Some("pages"));
        for id in ["", "community:", "other:app_1", "-a", "a/b", "a%26app%3D2", "Pages", &"a".repeat(101)] {
            assert_eq!(listing(id), None, "{id}");
        }
        assert_eq!(store_listing("you.mobius.desktop://auth/callback?code=c&state=s"), None);
        assert_eq!(store_listing("https://store/pages"), None);
    }

    #[test]
    fn a_shared_app_opens_on_its_store_page() {
        let page = "/shell/?app=store&intent=app%3Acommunity%3Aapp_1";
        assert_eq!(store_page("https://sam.example/", "community:app_1"), format!("https://sam.example{page}"));
        assert_eq!(store_page("https://sam.example/x?y=1", "community:app_1"), format!("https://sam.example{page}"));
        assert_eq!(store_page("http://127.0.0.1:47001/", "community:app_1"), format!("http://127.0.0.1:47001{page}"));
    }

    #[test]
    fn workspace_origin_accepts_plain_https_only() {
        assert_eq!(workspace_origin("https://sam.mobius.you/shell/?x=1").as_deref(), Some("https://sam.mobius.you"));
        assert_eq!(workspace_origin("https://a.example:8443/").as_deref(), Some("https://a.example:8443"));
        assert_eq!(workspace_origin("http://a.example/"), None);
        assert_eq!(workspace_origin("https://user:pw@a.example/"), None);
        assert_eq!(workspace_origin("nonsense"), None);
    }

    #[test]
    fn workspace_list_keeps_https_entries_with_defaults() {
        let data = json!({ "workspaces": [
            { "id": 7, "name": "Sam", "url": "https://sam.mobius.you", "status": "starting", "kind": "shared" },
            { "url": "https://b.example" },
            { "name": "insecure", "url": "http://c.example" },
            { "name": "no url" },
            "junk",
        ]});
        let list = parse_workspaces(&data);
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0],
            Workspace {
                id: "7".into(),
                name: "Sam".into(),
                url: "https://sam.mobius.you".into(),
                status: "starting".into(),
                kind: "shared".into()
            }
        );
        assert_eq!(list[1].name, "Möbius");
        assert_eq!(list[1].id, "https://b.example");
        assert_eq!(list[1].status, "running");
        assert_eq!(list[1].kind, "owned");
        assert!(parse_workspaces(&json!({})).is_empty());
    }

    #[test]
    fn web_session_must_open_on_mobius_you() {
        let good = json!({ "url": "https://www.mobius.you/app/v1/web-session/consume", "headers": { "Mobius-Web-Session-Code": "c1", "Bad": 3 } });
        let session = parse_web_session(&good, MOBIUS_BASE_URL).unwrap();
        assert_eq!(session.url, "https://www.mobius.you/app/v1/web-session/consume");
        assert_eq!(session.headers.len(), 1);
        assert_eq!(session.headers["Mobius-Web-Session-Code"], "c1");
        let elsewhere = json!({ "url": "https://www.mobius.you.evil.example/consume" });
        assert!(parse_web_session(&elsewhere, MOBIUS_BASE_URL).is_err());
        assert!(parse_web_session(&json!({}), MOBIUS_BASE_URL).is_err());
    }
}
