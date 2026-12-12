//! Links and sign-in popups for the Muse window.
//!
//! Every new-window and navigation request is classified narrowly: Muse
//! pages stay in the app, ordinary external links open in the system
//! browser, and genuine OAuth authorization endpoints open in a real popup
//! window (window.opener set) that shares the app's session. When such a
//! popup returns to a Muse URL, the main window is navigated to that exact
//! URL, so Muse receives the authorization code / state. Nothing is ever
//! swallowed silently: every request gets one of the three.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tauri::webview::{NewWindowFeatures, NewWindowResponse, WebviewWindowBuilder};
use tauri::{AppHandle, Manager, WebviewUrl};
use tauri_plugin_opener::OpenerExt;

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

/// Whether the main Muse window is inside a sign-in flow that started with
/// a genuine OAuth authorize request. While set, the window's navigations
/// are allowed (the identity provider's login / consent pages) until it
/// returns to a Muse host, which clears it.
static MAIN_AUTH_FLOW: AtomicBool = AtomicBool::new(false);

fn main_auth_flow() -> bool {
    MAIN_AUTH_FLOW.load(Ordering::Relaxed)
}

fn set_main_auth_flow(active: bool) {
    MAIN_AUTH_FLOW.store(active, Ordering::Relaxed);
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

/// Windows-only: let the system browser take the foreground after we open
/// a link. The opener hands the URL to the browser, but Windows' foreground
/// lock can leave the browser on another virtual desktop while MINNOWS
/// stays in front, so the user never sees the page they asked for. MINNOWS
/// is the foreground app when the user taps a link, so it may grant the
/// browser permission to bring its window forward (and switch desktops).
/// Declared directly against user32, so no new crate dependency is needed.
#[cfg(target_os = "windows")]
mod foreground {
    /// Allow any process to set the foreground window.
    pub fn allow_browser_foreground() {
        // ASFW_ANY = (DWORD)-1.
        const ASFW_ANY: u32 = 0xFFFF_FFFF;
        #[link(name = "user32")]
        extern "C" {
            fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
        }
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }
    }
}

/// Open a URL in the system browser (the opener plugin).
pub fn open_external(app: &AppHandle, url: &str) -> Result<(), String> {
    // Open the link first. This is the essential action and must never be
    // blocked by the best-effort focus grant below: in 0.1.4 the grant ran
    // first and links stopped opening at all.
    let result = app
        .opener()
        .open_url(url, None::<&str>)
        .map_err(|err| format!("could not open the browser: {err}"));
    // Best effort: let the browser come to the front. Granted after opening
    // so it can never prevent the link from opening.
    #[cfg(target_os = "windows")]
    foreground::allow_browser_foreground();
    result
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

/// Decide a same-window navigation in the main Muse window. It may leave
/// Muse hosts only as part of a sign-in flow: a genuine OAuth authorize
/// request starts the flow (and runs in the main window, so the session
/// lands in the app), and while the flow is active the identity provider's
/// pages are allowed until the window returns to a Muse host. Anything else
/// that would leave Muse is diverted to the system browser, so a link can
/// never navigate the main window away.
pub fn handle_navigation(app: &AppHandle, url: &tauri::Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if is_muse_host(&host) {
        // The sign-in flow returned to Muse: the flow is over.
        set_main_auth_flow(false);
        return true;
    }
    if is_oauth_authorize(url) {
        set_main_auth_flow(true);
        return true;
    }
    if main_auth_flow() {
        // Inside a sign-in flow: the provider's login / consent pages stay
        // in the app.
        return true;
    }
    let app = app.clone();
    let url = url.to_string();
    std::thread::spawn(move || {
        let _ = open_external(&app, &url);
    });
    false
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
    set_main_auth_flow(false);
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
