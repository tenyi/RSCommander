// Windows 發行版以 GUI 子系統執行，不附帶主控台視窗；除錯版保留主控台以便查看輸出。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use rscommander::app::{App, StartupPaths};
use rscommander::core::config::Config;

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    if mode.as_ref().is_some_and(|arg| arg == "--compare") {
        let (Some(left), Some(right)) = (args.next(), args.next()) else {
            eprintln!("usage: rscommander --compare <left file> <right file>");
            std::process::exit(2);
        };
        return rscommander::editor::run_compare(left.as_ref(), right.as_ref());
    }
    if mode.is_some_and(|arg| arg == "--edit") {
        let Some(path) = args.next() else {
            eprintln!("usage: rscommander --edit <file>");
            std::process::exit(2);
        };
        return rscommander::editor::run(path.as_ref());
    }
    let startup = StartupPaths::from_args(std::env::args().skip(1));
    // 啟動前先讀取設定檔中的 App Icon 樣式，讓視窗與 Dock 一開啟就套用使用者偏好的圖示。
    let initial_app_icon = Config::load_first(&Config::default_path()).app_icon;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([760.0, 480.0])
            .with_title("RSCommander")
            .with_icon(std::sync::Arc::new(rscommander::icons::app_icon_data(
                initial_app_icon,
                256,
            ))),
        // 由 `clipboard_keys` 依焦點轉換，檔案面板才收得到 Ctrl+X／C／V。
        clipboard_shortcuts: false,
        ..Default::default()
    };
    // 系統設定「偏好標籤頁：永遠」會把 Lister 併進主視窗並蓋住它；本程式的視窗一律獨立。
    #[cfg(target_os = "macos")]
    if let Some(main_thread) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSWindow::setAllowsAutomaticWindowTabbing(false, main_thread);
    }
    eframe::run_native(
        "RSCommander",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, startup)))),
    )
}
