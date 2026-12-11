//! Team Chat — the bottom-docked Zulip panel — and the link / popup fix.
//!
//! The panel is a third child webview (`teamchat`) in the main window, under
//! the title bar and the Muse page. It is OFF BY DEFAULT: the webview is
//! created at startup but hidden until the user turns it on from the tray.
//! The bot API key lives in the OS credential store (Windows Credential
//! Manager), never in a plain file and never in the webview's localStorage.
//!
//! The link / popup fix classifies every new-window and navigation request
//! narrowly: Muse pages stay in the app, ordinary external links open in
//! the system browser, and genuine OAuth authorization endpoints open in a
//! real popup window (window.opener set) that shares the app's session.
//! When such a popup returns to a Muse URL, the main window is navigated
//! to that exact URL, so Muse receives the authorization code / state.
//! Nothing is ever swallowed silently: every request gets one of the three.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use tauri::webview::{NewWindowFeatures, NewWindowResponse, WebviewWindowBuilder};
use tauri::{AppHandle, Manager, State, WebviewUrl};
use tauri_plugin_opener::OpenerExt;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Label of the Team Chat child webview.
pub const CHAT_LABEL: &str = "teamchat";

/// Height of the resting strip, in logical pixels. The client reports its
/// real height; this is the fallback, matching the Electron panel.
pub const STRIP_FALLBACK_HEIGHT: f64 = 136.0;

/// Expanded height: the larger of this fraction of the window and the minimum.
pub const EXPANDED_FRACTION: f64 = 0.55;
pub const EXPANDED_MIN_HEIGHT: f64 = 320.0;

/// Name of the settings file in the app config directory. Holds the
/// non-secret settings only (enabled, site, email, mode). The bot API key
/// is NOT in this file.
const SETTINGS_FILE: &str = "team-chat.json";

/// OS credential-store entry for the bot API key. Service is the app
/// identifier; one bot key per install.
const KEYRING_SERVICE: &str = "dev.minnows.desktop";
const KEYRING_USER: &str = "teamchat";

// ---------------------------------------------------------------------------
// Settings and config
// ---------------------------------------------------------------------------

/// Non-secret Team Chat settings, persisted in `team-chat.json`.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TeamChatSettings {
    /// Panel on. Off by default.
    #[serde(default)]
    pub enabled: bool,
    /// Zulip server URL (the user types it in; empty until they do).
    #[serde(default)]
    pub site: String,
    /// Bot email (the HTTP Basic auth username).
    #[serde(default)]
    pub email: String,
    /// "demo" or "live".
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mode() -> String {
    "demo".to_string()
}

/// Full config handed to the client, key included. The key is read from the
/// OS credential store at webview creation / on `tc_get_config`; it is never
/// written to a file or to localStorage.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TeamChatConfig {
    pub site: String,
    pub email: String,
    pub key: String,
    pub mode: String,
}

/// Runtime state for the panel.
pub struct TeamChatState {
    pub settings: Mutex<TeamChatSettings>,
    pub docked: Mutex<bool>,
    pub strip_height: Mutex<f64>,
    /// Whether the main Muse window is inside a sign-in flow that started
    /// with a genuine OAuth authorize request. While set, the window's
    /// navigations are allowed (the identity provider's login / consent
    /// pages) until it returns to a Muse host, which clears it. The Team
    /// Chat page never sets this.
    pub main_auth_flow: Mutex<bool>,
}

/// Load the saved settings and register the panel state. Called in setup,
/// before any window is created.
pub fn init(app: &AppHandle) -> Result<(), String> {
    let settings = load_settings(app);
    app.manage(TeamChatState {
        settings: Mutex::new(settings),
        docked: Mutex::new(true),
        strip_height: Mutex::new(STRIP_FALLBACK_HEIGHT),
        main_auth_flow: Mutex::new(false),
    });
    Ok(())
}

fn load_settings(app: &AppHandle) -> TeamChatSettings {
    let Ok(dir) = app.path().app_config_dir() else {
        return TeamChatSettings::default();
    };
    let Ok(text) = std::fs::read_to_string(dir.join(SETTINGS_FILE)) else {
        return TeamChatSettings::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_settings(app: &AppHandle, settings: &TeamChatSettings) -> Result<(), String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|err| format!("no settings folder: {err}"))?;
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("could not create the settings folder: {err}"))?;
    let text = serde_json::to_string_pretty(settings)
        .map_err(|err| format!("could not save Team Chat settings: {err}"))?;
    std::fs::write(dir.join(SETTINGS_FILE), text)
        .map_err(|err| format!("could not save Team Chat settings: {err}"))?;
    Ok(())
}

/// Whether the panel is on (the persisted tray setting).
pub fn is_enabled(app: &AppHandle) -> bool {
    let Some(state) = app.try_state::<TeamChatState>() else {
        return false;
    };
    state
        .settings
        .lock()
        .map(|settings| settings.enabled)
        .unwrap_or(false)
}

/// Read the full config (settings plus the key from the credential store).
pub fn read_config(app: &AppHandle) -> TeamChatConfig {
    let settings = load_settings(app);
    let key = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
        .and_then(|entry| entry.get_password())
        .unwrap_or_default();
    TeamChatConfig {
        site: settings.site,
        email: settings.email,
        key,
        mode: settings.mode,
    }
}

/// The script injected into the chat webview before any page script runs,
/// so the client's synchronous `loadConfig()` sees the real config
/// (including the key) without ever touching localStorage.
pub fn init_script(app: &AppHandle) -> String {
    let config = read_config(app);
    let json = serde_json::to_string(&config).unwrap_or_else(|_| "{}".to_string());
    format!("window.__MINNOWS_TEAMCHAT_CONFIG__ = {json};")
}

/// Height the panel should take, in logical pixels. Zero when off.
pub fn chat_height(app: &AppHandle, window_height: f64) -> f64 {
    let Some(state) = app.try_state::<TeamChatState>() else {
        return 0.0;
    };
    let Ok(settings) = state.settings.lock() else {
        return 0.0;
    };
    if !settings.enabled {
        return 0.0;
    }
    let docked = state.docked.lock().map(|d| *d).unwrap_or(true);
    let strip = state
        .strip_height
        .lock()
        .map(|h| *h)
        .unwrap_or(STRIP_FALLBACK_HEIGHT);
    if docked {
        strip.max(0.0)
    } else {
        (window_height * EXPANDED_FRACTION).max(EXPANDED_MIN_HEIGHT)
    }
}

/// Flip the panel on/off from the tray, persist it, and apply it.
/// Returns the new state.
pub fn toggle_enabled(app: &AppHandle) -> Result<bool, String> {
    let Some(state) = app.try_state::<TeamChatState>() else {
        return Err("Team Chat is not ready".to_string());
    };
    let enabled = {
        let mut settings = state.settings.lock().map_err(|err| err.to_string())?;
        settings.enabled = !settings.enabled;
        let enabled = settings.enabled;
        save_settings(app, &settings)?;
        enabled
    };
    apply_visibility(app, enabled);
    Ok(enabled)
}

/// Show or hide the chat webview and re-run the layout.
pub fn apply_visibility(app: &AppHandle, enabled: bool) {
    if let Some(chat) = app.get_webview(CHAT_LABEL) {
        if enabled {
            let _ = chat.show();
        } else {
            let _ = chat.hide();
        }
    }
    if let Some(window) = app.get_window(crate::MAIN) {
        crate::layout(&window);
    }
}

// ---------------------------------------------------------------------------
// Commands (Team Chat webview only)
// ---------------------------------------------------------------------------

/// These commands answer only to the Team Chat webview, never to a web page.
fn only_chat(webview: &tauri::Webview) -> Result<(), String> {
    if webview.label() == CHAT_LABEL {
        Ok(())
    } else {
        Err("not available here".to_string())
    }
}

/// The config for the client: settings plus the bot key from the credential
/// store. The key is returned to the page's memory only; the client must
/// not persist it anywhere.
#[tauri::command]
pub fn tc_get_config(webview: tauri::Webview) -> Result<TeamChatConfig, String> {
    only_chat(&webview)?;
    Ok(read_config(webview.app_handle()))
}

/// Save the config. The non-secret parts go in the settings file; the key
/// goes only in the OS credential store. An empty key clears the stored one.
#[tauri::command]
pub fn tc_set_config(
    webview: tauri::Webview,
    state: State<'_, TeamChatState>,
    config: TeamChatConfig,
) -> Result<(), String> {
    only_chat(&webview)?;
    let app = webview.app_handle();
    {
        let mut settings = state.settings.lock().map_err(|err| err.to_string())?;
        settings.site = config.site.clone();
        settings.email = config.email.clone();
        settings.mode = config.mode.clone();
        save_settings(app, &settings)?;
    }
    if config.key.is_empty() {
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER) {
            // Deleting a key that is not there is not an error for us.
            let _ = entry.delete_credential();
        }
    } else {
        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
            .map_err(|err| format!("could not open the credential store: {err}"))?;
        entry
            .set_password(&config.key)
            .map_err(|err| format!("could not save the bot key: {err}"))?;
    }
    Ok(())
}

/// The client reports its docked state and strip height; re-run the layout.
#[tauri::command]
pub fn tc_mode(
    webview: tauri::Webview,
    state: State<'_, TeamChatState>,
    docked: bool,
    strip_height: f64,
) -> Result<(), String> {
    only_chat(&webview)?;
    {
        let mut d = state.docked.lock().map_err(|err| err.to_string())?;
        *d = docked;
        let mut h = state.strip_height.lock().map_err(|err| err.to_string())?;
        *h = strip_height;
    }
    let window = webview.window();
    crate::layout(&window);
    Ok(())
}

// ---------------------------------------------------------------------------
// Link and popup fix
// ---------------------------------------------------------------------------

/// How to handle a URL the user (or a page) wants to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkAction {
    /// A Muse page: keep it inside the app.
    Stay,
    /// An ordinary external link: open in the system browser.
    External,
    /// An OAuth / connect / sign-in page: open in a dedicated popup window.
    Popup,
}

/// Which webview a navigation came from. The sign-in flow flag belongs to
/// the main Muse window only; the Team Chat page never signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavSource {
    Site,
    Chat,
}

/// Whether the main Muse window is inside a sign-in flow.
fn main_auth_flow(app: &AppHandle) -> bool {
    let Some(state) = app.try_state::<TeamChatState>() else {
        return false;
    };
    let Ok(flag) = state.main_auth_flow.lock() else {
        return false;
    };
    *flag
}

fn set_main_auth_flow(app: &AppHandle, active: bool) {
    if let Some(state) = app.try_state::<TeamChatState>() {
        if let Ok(mut flag) = state.main_auth_flow.lock() {
            *flag = active;
        }
    }
}

/// Hosts whose pages are Muse itself. The web sign-in lives on
/// auth.muse.ai (Meta's authentication domain, covered by *.muse.ai);
/// agent.meta.ai is the Muse app's other origin. These pages stay in the
/// app, so the session lands in MINNOWS.
fn is_muse_host(host: &str) -> bool {
    host == "muse.ai"
        || host.ends_with(".muse.ai")
        || host == "agent.meta.ai"
        || host.ends_with(".agent.meta.ai")
}

/// A genuine OAuth authorization endpoint. Only this makes a URL a
/// sign-in flow — never a host alone, and never a path word. An ordinary
/// link to github.com, slack.com, google.com or facebook.com carries no
/// OAuth parameters, so it is not an authorize request and goes to the
/// system browser. A real authorize request carries `response_type` and
/// `client_id` (OAuth 2.0); some endpoints omit `response_type`, so a
/// `client_id` + `redirect_uri` pair on an authorize / oauth path counts
/// too.
fn is_oauth_authorize(url: &tauri::Url) -> bool {
    let params: std::collections::HashMap<String, String> =
        url.query_pairs().into_owned().collect();
    let has = |key: &str| params.contains_key(key);
    if has("response_type") && has("client_id") {
        return true;
    }
    if has("client_id") && has("redirect_uri") {
        let path = url.path().to_ascii_lowercase();
        if path.contains("authorize") || path.contains("oauth") {
            return true;
        }
    }
    false
}

/// Classify a new-window (`window.open`) request. Unparseable URLs go to
/// the system browser rather than being swallowed.
pub fn classify_new_window(url_str: &str) -> LinkAction {
    let Ok(url) = url_str.parse::<tauri::Url>() else {
        return LinkAction::External;
    };
    // The app's own pages always stay.
    if url.scheme() == "tauri" || url.scheme() == "app" {
        return LinkAction::Stay;
    }
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if host == "localhost" || host == "ipc.localhost" {
        return LinkAction::Stay;
    }
    if is_muse_host(&host) {
        return LinkAction::Stay;
    }
    if is_oauth_authorize(&url) {
        return LinkAction::Popup;
    }
    LinkAction::External
}

/// Open a URL in the system browser (the opener plugin).
pub fn open_external(app: &AppHandle, url: &str) -> Result<(), String> {
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|err| format!("could not open the browser: {err}"))
}

static POPUP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Decide a new-window request. A Muse page or a genuine OAuth authorize
/// request gets a real popup window (see `create_popup_window`); ordinary
/// links go to the system browser. Returning `Create` hands the window to
/// the WebView2 engine as the new window for this `window.open`, so
/// `window.opener` is set in the popup.
pub fn handle_new_window(
    app: &AppHandle,
    url: &tauri::Url,
    features: NewWindowFeatures,
) -> NewWindowResponse<tauri::Wry> {
    match classify_new_window(url.as_str()) {
        LinkAction::Stay => match create_popup_window(app, url, features, false) {
            Some(window) => NewWindowResponse::Create { window },
            None => NewWindowResponse::Deny,
        },
        LinkAction::Popup => match create_popup_window(app, url, features, true) {
            Some(window) => NewWindowResponse::Create { window },
            None => NewWindowResponse::Deny,
        },
        LinkAction::External => {
            let app = app.clone();
            let url = url.to_string();
            std::thread::spawn(move || {
                let _ = open_external(&app, &url);
            });
            NewWindowResponse::Deny
        }
    }
}

/// Decide a same-window navigation. The main Muse window may leave Muse
/// hosts only as part of a sign-in flow: a genuine OAuth authorize request
/// starts the flow (and runs in the main window, so the session lands in
/// the app), and while the flow is active the identity provider's pages
/// are allowed until the window returns to a Muse host. Anything else
/// that would leave Muse is diverted to the system browser, so a link can
/// never navigate the main window away. The Team Chat page never signs
/// in: Muse pages stay, everything else goes to the browser.
pub fn handle_navigation(app: &AppHandle, source: NavSource, url: &tauri::Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    match source {
        NavSource::Site => {
            if is_muse_host(&host) {
                // The sign-in flow returned to Muse: the flow is over.
                set_main_auth_flow(app, false);
                return true;
            }
            if is_oauth_authorize(url) {
                set_main_auth_flow(app, true);
                return true;
            }
            if main_auth_flow(app) {
                // Inside a sign-in flow: the provider's login / consent
                // pages stay in the app.
                return true;
            }
            let app = app.clone();
            let url = url.to_string();
            std::thread::spawn(move || {
                let _ = open_external(&app, &url);
            });
            false
        }
        NavSource::Chat => {
            if is_muse_host(&host) {
                return true;
            }
            let app = app.clone();
            let url = url.to_string();
            std::thread::spawn(move || {
                let _ = open_external(&app, &url);
            });
            false
        }
    }
}

/// Build a real popup window for a `window.open` request and return it, so
/// the caller hands it to the WebView2 engine as the new window
/// (`NewWindowResponse::Create`). Because the engine ties the new WebView
/// to the `window.open` request, `window.opener` is set in the popup —
/// unlike a window built on a separate thread and detached from the
/// request (the old code, which left `opener` null and broke sign-in).
/// Wry defers the new-window handler to the message loop, so building the
/// window here is safe; this is the pattern in Tauri's own
/// `on_new_window` documentation. The popup shares the app's session (the
/// same WebView2 environment as the main window) and shows the real URL
/// in its title, so the user can see what they are signing in to.
fn create_popup_window(
    app: &AppHandle,
    url: &tauri::Url,
    features: NewWindowFeatures,
    is_oauth: bool,
) -> Option<tauri::WebviewWindow<tauri::Wry>> {
    let label = format!("popup-{}", POPUP_COUNTER.fetch_add(1, Ordering::Relaxed));
    let app_nav = app.clone();
    let app_new = app.clone();
    let label_nav = label.clone();
    // Whether this popup is carrying a sign-in flow. Set at creation for
    // an OAuth popup; a Muse popup flips to true if it later navigates to
    // an authorize request.
    let is_oauth = std::sync::Arc::new(AtomicBool::new(is_oauth));
    let is_oauth_nav = is_oauth.clone();
    let result = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url.clone()))
        .title(url.as_str())
        .inner_size(560.0, 760.0)
        .min_inner_size(420.0, 520.0)
        .window_features(features)
        .on_navigation(move |nav_url| {
            // Show the real URL in the title bar.
            if let Some(window) = app_nav.get_webview_window(&label_nav) {
                let _ = window.set_title(nav_url.as_str());
            }
            popup_navigation(&app_nav, &label_nav, &is_oauth_nav, nav_url)
        })
        .on_new_window(move |new_url, features| handle_new_window(&app_new, &new_url, features))
        .build();
    match result {
        Ok(window) => Some(window),
        Err(err) => {
            eprintln!("MINNOWS: could not open the popup window: {err}");
            None
        }
    }
}

/// Decide a navigation inside a popup window.
fn popup_navigation(
    app: &AppHandle,
    label: &str,
    is_oauth: &std::sync::Arc<AtomicBool>,
    url: &tauri::Url,
) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if is_oauth.load(Ordering::Relaxed) {
        if is_muse_host(&host) {
            // The sign-in returned to Muse. Deliver the callback (below)
            // and keep the popup from loading it.
            deliver_callback(app, label, url);
            return false;
        }
        // Inside a sign-in flow: the provider's pages stay here, so an
        // intermediate page can never kick the user out to the browser
        // mid-flow.
        return true;
    }
    if is_oauth_authorize(url) {
        // A sign-in started from this popup: it is an OAuth popup now.
        is_oauth.store(true, Ordering::Relaxed);
        return true;
    }
    if is_muse_host(&host) {
        return true;
    }
    // Anything else leaves the popup for the system browser.
    let app = app.clone();
    let url = url.to_string();
    std::thread::spawn(move || {
        let _ = open_external(&app, &url);
    });
    false
}

/// Deliver an OAuth callback: navigate the main window TO the exact URL
/// the popup reached, so Muse receives the authorization code / state,
/// and close the popup. The main window is never merely reloaded —
/// reloading would lose the approval. Runs on a separate thread: closing
/// a window from inside its own navigation handler can deadlock on
/// Windows.
fn deliver_callback(app: &AppHandle, label: &str, url: &tauri::Url) {
    set_main_auth_flow(app, false);
    let app = app.clone();
    let label = label.to_string();
    let url = url.clone();
    std::thread::spawn(move || {
        if let Some(site) = app.get_webview(crate::SITE) {
            if let Err(err) = site.navigate(url) {
                eprintln!(
                    "MINNOWS: could not navigate the main window to the sign-in callback: {err}"
                );
            }
        }
        if let Some(window) = app.get_webview_window(&label) {
            let _ = window.close();
        }
    });
}
