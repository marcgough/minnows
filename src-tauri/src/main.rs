// MINNOWS: a small desktop window for the Muse website.
//
// The window shows the website exactly as a browser would. Sign-in happens on
// the website itself; this app never sees or stores a password. The page is
// given no access to this app's commands (no capability is defined for it).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod links;
mod local_access;

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::WebviewBuilder,
    window::WindowBuilder,
    AppHandle, LogicalPosition, LogicalSize, Manager, WebviewUrl, WindowEvent,
};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

const HOME_URL: &str = "https://muse.ai/";
const MAIN: &str = "main";
/// The main window holds two views: MINNOWS's own title bar on top and the
/// website underneath. Only the title bar may call `bar_action`.
const BAR: &str = "bar";
pub(crate) const SITE: &str = "site";
const BAR_HEIGHT: f64 = 73.0;

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_window(MAIN) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
    if let Some(site) = app.get_webview(SITE) {
        let _ = site.set_focus();
    }
}

/// Keep the title bar across the top and the website filling the rest.
fn layout(window: &tauri::Window) {
    let Ok(size) = window.inner_size() else {
        return;
    };
    let size = size.to_logical::<f64>(window.scale_factor().unwrap_or(1.0));
    let app = window.app_handle();
    if let Some(bar) = app.get_webview(BAR) {
        let _ = bar.set_position(LogicalPosition::new(0.0, 0.0));
        let _ = bar.set_size(LogicalSize::new(size.width, BAR_HEIGHT));
    }
    if let Some(site) = app.get_webview(SITE) {
        let _ = site.set_position(LogicalPosition::new(0.0, BAR_HEIGHT));
        let _ = site.set_size(LogicalSize::new(
            size.width,
            (size.height - BAR_HEIGHT).max(0.0),
        ));
    }
}

/// The buttons on MINNOWS's own title bar. Refused for any other view, so the
/// website cannot call it.
#[tauri::command]
async fn bar_action(webview: tauri::Webview, action: String) -> Result<BarState, String> {
    if webview.label() != BAR {
        return Err("not available here".to_string());
    }
    let window = webview.window();
    let app = webview.app_handle();
    let _ = match action.as_str() {
        // Step the user through connecting Tailscale or turning on screenshots.
        "tailscale" | "screenshots" => {
            local_access::open_guide(app, &action);
            Ok(())
        }
        "local" => {
            local_access::open_window(webview.app_handle());
            Ok(())
        }
        "min" => window.minimize(),
        "max" => {
            if window.is_maximized().unwrap_or(false) {
                window.unmaximize()
            } else {
                window.maximize()
            }
        }
        "close" => window.hide(),
        "drag" => window.start_dragging(),
        // "state" changes nothing; it only asks what to show.
        _ => Ok(()),
    };
    let lights = local_access::lights(app).await;
    Ok(BarState {
        sharing: lights.access,
        tailscale: lights.tailscale,
        screenshots: lights.screenshots,
    })
}

/// What the title bar shows as switched on.
#[derive(serde::Serialize)]
struct BarState {
    /// Green light on Computer Access: it is on and Muse can reach it.
    sharing: bool,
    /// Green light on Tailscale: this PC is connected to its Tailscale network.
    tailscale: bool,
    /// Green light on Screenshots: they are on and Muse can ask for one.
    screenshots: bool,
}

static PINNED: AtomicBool = AtomicBool::new(false);

/// Hotkey behaviour: bring the window forward, or tuck it away if it is
/// already the window in front.
fn toggle_main(app: &AppHandle) {
    if let Some(w) = app.get_window(MAIN) {
        let visible = w.is_visible().unwrap_or(false);
        let focused = w.is_focused().unwrap_or(false);
        if visible && focused {
            let _ = w.hide();
        } else {
            show_main(app);
        }
    }
}

/// MINNOWS was first released as "3oz", with the identifier below. Its
/// settings, keys and Muse sign-in are moved to the new name once, before any
/// window opens, so nobody has to set it up again.
const OLD_IDENTIFIER: &str = "com.threeoz.desktop";

fn move_from_old_name(app: &tauri::AppHandle) {
    let dirs = [app.path().app_config_dir(), app.path().app_local_data_dir()];
    for new in dirs.into_iter().flatten() {
        let Some(old) = new.parent().map(|parent| parent.join(OLD_IDENTIFIER)) else {
            continue;
        };
        if new.exists() || !old.is_dir() {
            continue;
        }
        // A whole folder moves in one step. If the old app still has it open,
        // fall back to copying the small files that matter.
        if std::fs::rename(&old, &new).is_err() && std::fs::create_dir_all(&new).is_ok() {
            for name in [
                "local-access.json",
                "local-access-host-key",
                "audit-log.jsonl",
            ] {
                let _ = std::fs::copy(old.join(name), new.join(name));
            }
        }
    }
}

fn main() {
    // If start-up fails, leave the reason where it can be found: the app has
    // no console window to print it to.
    std::panic::set_hook(Box::new(|info| {
        let path = std::env::temp_dir().join("minnows-error.log");
        let _ = std::fs::write(path, format!("{info}\n"));
        eprintln!("{info}");
    }));

    tauri::Builder::default()
        // A second launch brings the first one forward instead of starting again.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            bar_action,
            local_access::la_status,
            local_access::la_set_enabled,
            local_access::la_add_folder,
            local_access::la_remove_folder,
            local_access::la_set_writable,
            local_access::la_add_key,
            local_access::la_remove_key,
            local_access::la_add_command,
            local_access::la_remove_command,
            local_access::la_set_command_tier,
            local_access::la_set_screenshots,
            local_access::la_set_every_time,
            local_access::la_forget_session,
            local_access::la_open_log,
            local_access::la_guide_open,
            local_access::ap_pending,
            local_access::ap_answer,
        ])
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        toggle_main(app);
                    }
                })
                .build(),
        )
        .setup(|app| {
            move_from_old_name(app.handle());
            let url: tauri::Url = HOME_URL.parse().expect("HOME_URL is a valid URL");
            // No Windows title bar: MINNOWS draws its own, taller one (ui/bar.html)
            // with the logo, its functions and the window buttons.
            let (width, height) = (1100.0, 780.0);
            let window = WindowBuilder::new(app, MAIN)
                .title("MINNOWS")
                .inner_size(width, height)
                .min_inner_size(420.0, 520.0)
                .decorations(false)
                .build()
                .map_err(|e| format!("could not open the main window: {e}"))?;
            window
                .add_child(
                    WebviewBuilder::new(BAR, WebviewUrl::App("bar.html".into())),
                    LogicalPosition::new(0.0, 0.0),
                    LogicalSize::new(width, BAR_HEIGHT),
                )
                .map_err(|e| format!("could not create the title bar: {e}"))?;
            // The website: external links and OAuth flows are diverted, never
            // swallowed (see links::handle_navigation / handle_new_window).
            let app_handle = app.handle().clone();
            window
                .add_child(
                    WebviewBuilder::new(SITE, WebviewUrl::External(url))
                        .on_navigation({
                            let app = app_handle.clone();
                            move |nav_url| links::handle_navigation(&app, nav_url)
                        })
                        .on_new_window({
                            let app = app_handle.clone();
                            move |new_url, features| {
                                links::handle_new_window(&app, &new_url, features)
                            }
                        }),
                    LogicalPosition::new(0.0, BAR_HEIGHT),
                    LogicalSize::new(width, height - BAR_HEIGHT),
                )
                .map_err(|e| format!("could not open the website: {e}"))?;
            layout(&window);

            let open = MenuItem::with_id(app, "open", "Open MINNOWS", true, None::<&str>)?;
            // Keep MINNOWS above other windows. It starts off each time.
            let pin = CheckMenuItem::with_id(app, "pin", "Keep on top", true, false, None::<&str>)?;
            let reload = MenuItem::with_id(app, "reload", "Reload", true, None::<&str>)?;
            let home = MenuItem::with_id(app, "home", "Back to start page", true, None::<&str>)?;
            let local = MenuItem::with_id(app, "local", "Computer Access...", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &pin, &reload, &home, &local, &quit])?;

            let mut tray = TrayIconBuilder::with_id("tray")
                .tooltip("MINNOWS")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show_main(app),
                    "pin" => {
                        let pinned = !PINNED.load(Ordering::Relaxed);
                        PINNED.store(pinned, Ordering::Relaxed);
                        if let Some(w) = app.get_window(MAIN) {
                            let _ = w.set_always_on_top(pinned);
                        }
                    }
                    "reload" => {
                        if let Some(w) = app.get_webview(SITE) {
                            let _ = w.eval("window.location.reload()");
                        }
                    }
                    "home" => {
                        if let Some(w) = app.get_webview(SITE) {
                            if let Ok(url) = HOME_URL.parse() {
                                let _ = w.navigate(url);
                            }
                        }
                        show_main(app);
                    }
                    "local" => local_access::open_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                });
            // The tray gets the M mark: the fish cannot be read at the 16 pixels
            // the tray shows.
            match tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png")) {
                Ok(icon) => tray = tray.icon(icon),
                Err(_) => {
                    if let Some(icon) = app.default_window_icon() {
                        tray = tray.icon(icon.clone());
                    }
                }
            }
            tray.build(app)
                .map_err(|e| format!("could not create the tray icon: {e}"))?;

            local_access::init(app.handle())?;
            // `minnows.exe --local-access` opens straight to the Computer Access window.
            if std::env::args().any(|arg| arg == "--local-access") {
                local_access::open_window(app.handle());
            }

            // Alt+Shift+Space shows or hides the window from anywhere. If another
            // program already owns that key combination, carry on without it.
            let hotkey = Shortcut::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::Space);
            if let Err(err) = app.global_shortcut().register(hotkey) {
                eprintln!("MINNOWS: could not register Alt+Shift+Space: {err}");
            }

            Ok(())
        })
        // Closing the window keeps MINNOWS running in the tray; Quit is in the tray menu.
        .on_window_event(|window, event| {
            // Closing the approval window is a no; the window itself stays for
            // the next question.
            if window.label() == local_access::APPROVAL_WINDOW {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                    local_access::approval_window_closed(window.app_handle());
                }
                return;
            }
            if window.label() != MAIN {
                return;
            }
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = window.hide();
                }
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => layout(window),
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running MINNOWS");
}
