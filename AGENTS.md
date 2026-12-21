# 用 Rust 重新打造類似 Total Commander 的 跨平臺 檔案管理器

## 目標

 - 在 Windows、Linux、macOS 都要能正常編譯與執行
 - 視窗化 App
 

## Technique Stack

 - Rust
 
## 跨平台

 - `#[cfg]` 包住的程式碼只在對應平台編譯；只在單一平台開發時，其他平台的錯誤與警告會被藏住。
 - 只在某平台出現的「未使用」警告，用 `#[cfg(...)]` 或 `#[cfg_attr(..., allow(...))]` 處理，不要照編譯器建議直接刪除或改名，否則會弄壞另一個平台。
 - Edition 2024：`extern` 區塊必須寫成 `unsafe extern`。

## Windows 路徑

 - `fs::canonicalize` 在 Windows 會加上 `\\?\` 前綴，和其他路徑比對（`strip_prefix`、`==`）會失敗。
 - 改用 `panel::normalize_dir` / `normalize_file` 或 `platform::strip_extended_prefix`；測試也一樣，不要直接 `canonicalize`。

## UI 字串

 - UI 原始字串只用 ASCII，同時是翻譯 key；繁中譯文放在 `src/i18n/zh_tw.rs`。
 - 不要用 `✓ ↑ ← → ▲ ▼ • … —` 等字元：`egui_kittest` 預設字型缺字時會 panic。

## 完成前檢查

 - `cargo fmt --check`、`cargo clippy --all-targets`（零警告）、`cargo test` 都要通過。
 - UI 行為用 `egui_kittest` 寫測試。

## 專案慣例

 - Clean-room 重製：不得複製 Total Commander 的二進位、圖示、語言檔或說明內容。
 - 未經使用者要求，不要執行原版 `TOTALCMD64.EXE`。
 - Commit 訊息用 Conventional Commits，內容寫繁體中文。
