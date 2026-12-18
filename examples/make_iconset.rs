//! 產生 macOS `.iconset` 目錄所需的多尺寸 App 圖示 PNG。
//!
//! 透過 `rscommander::icons::app_icon_rgba` 程式化光柵化各解析度圖示，
//! 再交給 macOS `iconutil -c icns` 轉成 `RSCommander.icns`。

use rscommander::core::config::AppIconStyle;
use std::fs;
use std::path::PathBuf;

/// macOS iconutil 規格要求的 10 組檔名與對應像素尺寸。
const ICONSET_SPECS: &[(&str, usize)] = &[
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
    ("icon_512x512@2x.png", 1024),
];

fn main() {
    let mut args = std::env::args_os().skip(1);
    let out_dir = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/macos/RSCommander.iconset"));
    // 可選擇第二個參數指定 App Icon 款式（例如 rust_copper / dual_pane / classic_compass / liquid_glass）。
    let style = args
        .next()
        .and_then(|s| s.into_string().ok())
        .map(|s| AppIconStyle::from_code(&s))
        .unwrap_or_default();

    fs::create_dir_all(&out_dir).expect("無法建立 iconset 輸出目錄");

    for &(filename, size) in ICONSET_SPECS {
        let rgba = rscommander::icons::app_icon_rgba_for(style, size);
        let path = out_dir.join(filename);
        image::save_buffer(
            &path,
            &rgba,
            size as u32,
            size as u32,
            image::ColorType::Rgba8,
        )
        .unwrap_or_else(|err| panic!("寫入圖示失敗 ({}): {err}", path.display()));
    }
    println!(
        "已產生 {} 張圖示於 {}",
        ICONSET_SPECS.len(),
        out_dir.display()
    );
}
