//! Computer Access in the Windows (Tauri) app: its windows and the calls
//! they make. The engine itself is the shared `minnows-core` crate.

use std::sync::Arc;

use minnows_core::{
    Pending, Screenshots, State, View, TAILSCALE_DIR, TAILSCALE_DOWNLOAD, TAILSCALE_SIGNUP,
};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;

pub use minnows_core::Lights;

pub const SETTINGS_WINDOW: &str = "settings";
pub const APPROVAL_WINDOW: &str = "approval";
/// The small window that steps the user through setting up Tailscale or
/// screenshots, opened from the title bar.
pub const GUIDE_WINDOW: &str = "guide";

/// Load the saved choices and, if Computer Access was left on, start it.
pub fn init(app: &AppHandle) -> Result<(), String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|err| format!("no settings folder: {err}"))?;
    // The approval window exists from the start, hidden, and comes forward
    // only when there is a question.
    let _ = WebviewWindowBuilder::new(app, APPROVAL_WINDOW, WebviewUrl::App("approve.html".into()))
        .title("MINNOWS: approve?")
        .inner_size(540.0, 500.0)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .visible(false)
        .center()
        .build();
    let handle = app.clone();
    let state = State::new(dir, move |show| {
        if let Some(window) = handle.get_webview_window(APPROVAL_WINDOW) {
            if show {
                let _ = window.center();
                let _ = window.show();
                let _ = window.set_focus();
                let _ = window.request_user_attention(Some(tauri::UserAttentionType::Critical));
            } else {
                let _ = window.hide();
            }
        }
    });
    app.manage(state.clone());
    tauri::async_runtime::spawn(async move { state.start().await });
    Ok(())
}

pub async fn lights(app: &AppHandle) -> Lights {
    match app.try_state::<Arc<State>>().map(|s| s.inner().clone()) {
        Some(state) => state.lights().await,
        None => Lights {
            tailscale: minnows_core::server::tailscale_ip().is_some(),
            access: false,
            screenshots: false,
        },
    }
}

/// Open the guide window at one of its pages ("tailscale" or "screenshots"),
/// or bring it forward at that page if it is already open.
pub fn open_guide(app: &AppHandle, page: &str) {
    let page = if page == "screenshots" {
        "screenshots"
    } else {
        "tailscale"
    };
    if let Some(window) = app.get_webview_window(GUIDE_WINDOW) {
        let _ = window.eval(format!("location.hash = '{page}'"));
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(
        app,
        GUIDE_WINDOW,
        WebviewUrl::App(format!("guide.html#{page}").into()),
    )
    .title("MINNOWS setup")
    .inner_size(560.0, 760.0)
    .min_inner_size(460.0, 480.0)
    .build();
}

/// Open the Computer Access window, or bring it forward if it is already open.
pub fn open_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(SETTINGS_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(
        app,
        SETTINGS_WINDOW,
        WebviewUrl::App("settings.html".into()),
    )
    .title("MINNOWS Computer Access")
    .inner_size(680.0, 820.0)
    .min_inner_size(520.0, 520.0)
    .build();
}

/// These commands change what is shared from this PC, so they answer only to
/// MINNOWS's own Computer Access window, never to a web page.
fn only_settings(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == SETTINGS_WINDOW {
        Ok(())
    } else {
        Err("not available here".to_string())
    }
}

/// For the few commands the guide window also needs: reading the state and
/// choosing how screenshots work.
fn only_own(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == SETTINGS_WINDOW || window.label() == GUIDE_WINDOW {
        Ok(())
    } else {
        Err("not available here".to_string())
    }
}

type Shared<'a> = tauri::State<'a, Arc<State>>;

#[tauri::command]
pub async fn la_status(window: WebviewWindow, state: Shared<'_>) -> Result<View, String> {
    only_own(&window)?;
    Ok(state.status().await)
}

#[tauri::command]
pub async fn la_set_enabled(
    window: WebviewWindow,
    state: Shared<'_>,
    enabled: bool,
) -> Result<View, String> {
    only_settings(&window)?;
    state.set_enabled(enabled).await
}

#[tauri::command]
pub async fn la_add_folder(
    app: AppHandle,
    window: WebviewWindow,
    state: Shared<'_>,
) -> Result<View, String> {
    only_settings(&window)?;
    let picked = app
        .dialog()
        .file()
        .set_title("Choose a folder to share with Muse")
        .blocking_pick_folder();
    match picked {
        Some(picked) => {
            let path = picked
                .into_path()
                .map_err(|_| "That folder cannot be used.".to_string())?;
            state.add_folder(path).await
        }
        None => Ok(state.status().await),
    }
}

#[tauri::command]
pub async fn la_remove_folder(
    window: WebviewWindow,
    state: Shared<'_>,
    name: String,
) -> Result<View, String> {
    only_settings(&window)?;
    state.remove_folder(name).await
}

#[tauri::command]
pub async fn la_set_writable(
    window: WebviewWindow,
    state: Shared<'_>,
    name: String,
    mode: String,
) -> Result<View, String> {
    only_settings(&window)?;
    state.set_writable(name, mode).await
}

#[tauri::command]
pub async fn la_add_key(
    window: WebviewWindow,
    state: Shared<'_>,
    pasted: String,
) -> Result<View, String> {
    only_settings(&window)?;
    state.add_key(pasted).await
}

#[tauri::command]
pub async fn la_remove_key(
    window: WebviewWindow,
    state: Shared<'_>,
    fingerprint: String,
) -> Result<View, String> {
    only_settings(&window)?;
    state.remove_key(fingerprint).await
}

#[tauri::command]
pub async fn la_add_command(
    window: WebviewWindow,
    state: Shared<'_>,
    name: String,
    folder: String,
    line: String,
    extra_args: bool,
    tier: u8,
) -> Result<View, String> {
    only_settings(&window)?;
    state
        .add_command(name, folder, line, extra_args, tier)
        .await
}

#[tauri::command]
pub async fn la_remove_command(
    window: WebviewWindow,
    state: Shared<'_>,
    name: String,
) -> Result<View, String> {
    only_settings(&window)?;
    state.remove_command(name).await
}

#[tauri::command]
pub async fn la_set_command_tier(
    window: WebviewWindow,
    state: Shared<'_>,
    name: String,
    tier: u8,
) -> Result<View, String> {
    only_settings(&window)?;
    state.set_command_tier(name, tier).await
}

#[tauri::command]
pub async fn la_set_screenshots(
    window: WebviewWindow,
    state: Shared<'_>,
    mode: Screenshots,
) -> Result<View, String> {
    only_own(&window)?;
    state.set_screenshots(mode).await
}

#[tauri::command]
pub async fn la_set_every_time(
    window: WebviewWindow,
    state: Shared<'_>,
    every_time: bool,
) -> Result<View, String> {
    only_settings(&window)?;
    state.set_every_time(every_time).await
}

#[tauri::command]
pub async fn la_forget_session(window: WebviewWindow, state: Shared<'_>) -> Result<View, String> {
    only_settings(&window)?;
    Ok(state.forget_session().await)
}

/// Show the full record in Notepad.
#[tauri::command]
pub async fn la_open_log(window: WebviewWindow, state: Shared<'_>) -> Result<(), String> {
    only_settings(&window)?;
    std::process::Command::new("notepad.exe")
        .arg(state.log_file())
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("Could not open the log: {err}"))
}

/// The guide window's buttons: open Tailscale's download page in the browser,
/// start the Tailscale app so the user can sign in, or open the Computer
/// Access window.
#[tauri::command]
pub async fn la_guide_open(
    app: AppHandle,
    window: WebviewWindow,
    what: String,
) -> Result<(), String> {
    only_own(&window)?;
    match what.as_str() {
        // The Computer Access window's "Set up Tailscale" opens the guide.
        "guide" => {
            open_guide(&app, "tailscale");
            Ok(())
        }
        // explorer.exe hands a web address to the default browser.
        "download" => std::process::Command::new("explorer.exe")
            .arg(TAILSCALE_DOWNLOAD)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("Could not open the browser: {err}")),
        "tailscale" => std::process::Command::new(
            std::path::Path::new(TAILSCALE_DIR).join("tailscale-ipn.exe"),
        )
        .spawn()
        .map(|_| ())
        .map_err(|_| "Tailscale is not installed yet.".to_string()),
        "signup" => std::process::Command::new("explorer.exe")
            .arg(TAILSCALE_SIGNUP)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("Could not open the browser: {err}")),
        "files" => {
            open_window(&app);
            Ok(())
        }
        _ => Err("not available here".to_string()),
    }
}

/// The approval window closed without an answer: that is a no.
pub fn approval_window_closed(app: &AppHandle) {
    if let Some(state) = app.try_state::<Arc<State>>() {
        state.deny_current();
    }
}

fn only_approval(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == APPROVAL_WINDOW {
        Ok(())
    } else {
        Err("not available here".to_string())
    }
}

/// The question waiting for an answer, for the approval window only.
#[tauri::command]
pub async fn ap_pending(
    window: WebviewWindow,
    state: Shared<'_>,
) -> Result<Option<Pending>, String> {
    only_approval(&window)?;
    Ok(state.pending())
}

/// The answer, from the approval window only: a click on this PC.
#[tauri::command]
pub async fn ap_answer(
    window: WebviewWindow,
    state: Shared<'_>,
    id: u64,
    answer: String,
) -> Result<(), String> {
    only_approval(&window)?;
    state.answer(id, &answer);
    Ok(())
}
