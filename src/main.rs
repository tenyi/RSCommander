// Windows 發行版以 GUI 子系統執行，不附帶主控台視窗；除錯版保留主控台以便查看輸出。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use rscommander::app::{App, StartupPaths};
use rscommander::core::config::{Config, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH};

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    if mode.as_ref().is_some_and(|arg| arg == "--updater") {
        #[cfg(feature = "update-check")]
        {
            match rscommander::updates::install::parse_updater_args(args) {
                Ok(updater_args) => return rscommander::updates::ui::run_updater(updater_args),
                Err(err) => {
                    eprintln!("usage: rscommander --updater --tag <tag> --target <exe>: {err}");
                    std::process::exit(2);
                }
            }
        }
        #[cfg(not(feature = "update-check"))]
        {
            eprintln!("updater is disabled in this build");
            std::process::exit(2);
        }
    }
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
    // 過濾更新器重啟時帶入的 `--cleanup-updater <dir>`，避免被當成啟動資料夾路徑。
    #[cfg(feature = "update-check")]
    let mut cleanup_dir: Option<std::path::PathBuf> = None;
    let mut startup_args = Vec::new();
    let mut raw_args = std::env::args_os().skip(1);
    while let Some(arg) = raw_args.next() {
        if arg == "--cleanup-updater" {
            let dir = raw_args.next();
            #[cfg(feature = "update-check")]
            if let Some(dir) = dir {
                cleanup_dir = Some(std::path::PathBuf::from(dir));
            }
            #[cfg(not(feature = "update-check"))]
            let _ = dir;
            continue;
        }
        startup_args.push(arg.to_string_lossy().into_owned());
    }
    #[cfg(feature = "update-check")]
    rscommander::updates::install::spawn_post_update_cleanup(cleanup_dir);

    let startup = StartupPaths::from_args(startup_args);
    // 啟動前先讀取設定檔，讓視窗尺寸與 App Icon 在開啟當下就套用使用者偏好。
    let initial_cfg = Config::load_first(&Config::default_path());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(initial_cfg.window_size())
            .with_min_inner_size([MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT])
            .with_title("RSCommander")
            .with_icon(std::sync::Arc::new(rscommander::icons::app_icon_data(
                initial_cfg.app_icon,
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
