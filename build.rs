//! 將應用程式圖示嵌入 Windows 執行檔，供檔案總管與捷徑顯示。

/// 由預設款式 `assets/icons/app/tabs_rust.png` 轉出的多尺寸圖示；更換預設款式時需一併更新。
const ICON: &str = "assets/app.ico";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");

    // build.rs 以主機平台編譯，需在執行期判斷目標平台。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon(ICON)
            .compile()
            .expect("無法嵌入 Windows 圖示資源");
    }
}
