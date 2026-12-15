#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, feature = "typecheck"))]
mod engine;
#[cfg(any(windows, feature = "typecheck"))]
mod volume;
#[cfg(any(windows, feature = "typecheck"))]
mod pins;
mod settings;
mod ui;

#[cfg(any(windows, feature = "typecheck"))]
#[path = "win.rs"]
mod platform;
#[cfg(not(any(windows, feature = "typecheck")))]
#[path = "stub.rs"]
mod platform;

fn main() -> eframe::Result {
    match std::env::args().nth(1).as_deref() {
        // Headless helper that keeps the visual effects applied.
        Some("--background") => {
            platform::run_agent();
            return Ok(());
        }
        // Escape hatch if the taskbar ever looks wrong: `TaskbarStudio.exe --restore`.
        Some("--restore") => {
            let report = platform::restore();
            let mut cfg = settings::Config::load();
            cfg.applied = None;
            cfg.autostart = false;
            let _ = cfg.save();
            platform::notify(&report.message("Taskbar restored."));
            return Ok(());
        }
        _ => {}
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Taskbar Studio")
            .with_inner_size([1040.0, 700.0])
            .with_min_inner_size([860.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Taskbar Studio",
        options,
        Box::new(|cc| Ok(Box::new(ui::Studio::new(&cc.egui_ctx)))),
    )
}
