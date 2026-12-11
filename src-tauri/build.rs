fn main() {
    // List the app's own commands so that each must be granted to a window by
    // name (see capabilities/). A window with no grant can call none of them.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "bar_action",
            "tc_get_config",
            "tc_set_config",
            "tc_mode",
            "la_status",
            "la_set_enabled",
            "la_add_folder",
            "la_remove_folder",
            "la_set_writable",
            "la_add_key",
            "la_remove_key",
            "la_add_command",
            "la_remove_command",
            "la_set_command_tier",
            "la_set_screenshots",
            "la_set_every_time",
            "la_forget_session",
            "la_open_log",
            "la_guide_open",
            "ap_pending",
            "ap_answer",
        ]),
    ))
    .expect("failed to run the Tauri build step");
}
