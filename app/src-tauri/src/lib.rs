#[cfg(desktop)]
mod desktop;
mod live;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut context = tauri::generate_context!();
    // The interface comes from the newest signed bundle when there is one (live.rs).
    let live = live::install(&mut context);
    let builder = tauri::Builder::default().manage(live);
    #[cfg(desktop)]
    let builder = desktop::setup(builder).invoke_handler(tauri::generate_handler![
        desktop::notify,
        desktop::set_unread,
        desktop::check_update,
        desktop::install_update,
        desktop::autostart_enabled,
        desktop::set_autostart,
        desktop::app_version,
        live::ui_status,
        live::ui_booted,
        live::ui_check_now,
        live::ui_apply
    ]);
    #[cfg(mobile)]
    let builder = builder.invoke_handler(tauri::generate_handler![
        live::ui_status,
        live::ui_booted,
        live::ui_check_now,
        live::ui_apply
    ]);
    builder.run(context).expect("failed to start the application");
}
