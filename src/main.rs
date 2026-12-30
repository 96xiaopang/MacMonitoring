//! MacMonitoring — an iStat Menus style menu bar monitor.
//!
//! `main.rs` only bootstraps the process: headless self-checks first, then
//! the gpui app with the `AppState` model (`app.rs`). The env-var driven
//! diagnostics live in `diag.rs`; windows and panels in `panel.rs` /
//! `settings_ui.rs`; native status items and their menu in `status_item.rs` /
//! `app.rs`; the sampling readers in `sensors/`.

mod app;
mod diag;
mod history;
mod panel;
mod sensors;
mod settings;
mod settings_ui;
mod spark;
mod status_item;

fn main() {
    if diag::run_headless_checks() {
        return;
    }
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    app.run(|cx| {
        gpui_kit::init(cx);
        let state = app::AppState::new();
        state.start(cx);
        diag::maybe_start(cx, &state);
    });
}
