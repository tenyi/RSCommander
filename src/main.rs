use eframe::egui;
use rscommander::app::{App, StartupPaths};

fn main() -> eframe::Result {
    let startup = StartupPaths::from_args(std::env::args().skip(1));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([760.0, 480.0])
            .with_title("RSCommander")
            .with_icon(std::sync::Arc::new(egui::IconData {
                rgba: rscommander::icons::app_icon_rgba(256),
                width: 256,
                height: 256,
            })),
        ..Default::default()
    };
    eframe::run_native(
        "RSCommander",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, startup)))),
    )
}
