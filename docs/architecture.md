# RSCommander 架構與路線圖

## 1. 設計目標

- **Clean-room**：只依功能規格、公開慣例與出貨文件重建，不複製 Total Commander 的二進位、資源、說明文字或外掛二進位。
- **可測試的核心**：所有檔案系統邏輯與 UI 無關，能在沒有視窗的環境跑單元測試。
- **可取消的背景工作**：複製 / 移動 / 刪除在背景執行緒執行，UI 以通道接收進度並保持可操作。
- **Windows 優先**：檔案屬性、回收筒、Shell 開啟、磁碟列舉、本機時間與檔案剪貼簿使用 Win32 FFI；其他平台提供編譯用 fallback。

## 2. 技術選擇

| 項目 | 選擇 | 理由 |
| --- | --- | --- |
| 語言 | Rust 2021（`eframe 0.37` 需要 rustc 1.95+） | 安全、單一執行檔、易做純函式測試 |
| GUI | `eframe 0.37` + `egui` + `egui_extras`，後端 `wgpu` | 快速實作可操作 UI、即時模式鍵盤 / 表格 / 對話框；`wgpu` 在 Windows 走 DX12 / Vulkan。最初試 `glow` 但在本機 OpenGL 2.0 context 建立失敗。 |
| 表格 | `egui_extras::TableBuilder` | 虛擬化列、固定表頭、可點擊列 / 排序 |
| 設定 | 自製 `rscommander.ini`（`key=value`） | 零額外相依、可攜式；與 TC `wincmd.ini` 分開，之後可加 importer |
| Windows API | 直接 `extern "system"` FFI（`kernel32`、`user32`、`shell32`） | 不引入大型 `windows` crate；只需磁碟 / Shell / 時間 / 剪貼簿等少數 API |
| 序列化 | 無（手寫 INI） | 避免額外相依與版本解析問題 |
| 字型 | `eframe` 內建 `system_fonts`（fontique / DirectWrite 後備） | 中文字自動 fallback，不必內嵌字型檔 |
| ZIP | `zip 8.6`（`default-features=false`，僅 `deflate-flate2`）+ `flate2` | 純 Rust 讀寫 ZIP（Stored / Deflate），不依賴原版 DLL |
| 圖片 | `image 0.25`（png / jpeg / gif / bmp / webp） | Quick View 解碼圖片；限制大小與尺寸避免超大配置 |
| UI 測試 | `egui_kittest 0.37`（dev-dependency，`eframe` feature） | 無頭模擬按鍵 / 點擊，驗證對話框與背景工作流程 |

`Cargo.lock` 已提交，鎖定 0.37 系列與 `wgpu 30.0.2`；第一次建置仍需下載未快取的 crate。

## 3. 模組圖

```
main.rs ──> app::App (eframe::App)
              ├── app.rs        UI 狀態、鍵盤、Action、Modal 對話框、背景 Job、剪貼簿
              ├── panel.rs      Panel / Tab（路徑、entries、選取、歷史、排序、filter、
              │                 每目錄游標 / 選取記憶）
              ├── viewer.rs     F3 檢視器內容（文字 / hex / UTF-16 BOM）
              └── core/
                    entry.rs     FileEntry / EntryKind / FILE_ATTRIBUTE_*
                    listing.rs   read_dir → 過濾 → 排序 → 加上 ".."
                    wildcard.rs  `*` `?` `;` 遮罩比對
                    format.rs    千分位大小、日期、屬性欄
                    ops.rs       copy / move / delete / recycle / mkdir / new file
                                 + 受控版本（進度、取消、ConflictPolicy）
                    rename.rs    多重改名規則、計畫、兩階段執行
                    archive.rs   ZIP 列表 / entry 讀取 / 解壓 / 壓縮（受控進度 / 取消）
                    search.rs    遞迴檔名 / 內容搜尋（進度 / 取消）
                    compare.rs   位元組比較、文字 LCS 逐行 diff、二進位 / 大檔摘要、
                                 Compare file lists 清單比較、Compare by content 選取配對
                    sync.rs      目錄同步掃描、動作建議 / 循環、受控複製 / 刪除
                    platform.rs  drive 列舉、剩餘空間、ShellExecuteW、
                                 SHFileOperationW、本地時間、路徑比較、
                                 剪貼簿（CF_HDROP / Preferred DropEffect）
                    config.rs    rscommander.ini parse / serialize / save fallback
                    fonts.rs     系統字型列舉 + TrueType/OpenType `name` 表解析（家族 / 粗體子家族）
```

### 資料流

1. **檔案系統 → 畫面**：`Tab` 保存 `path` 與 `entries: Vec<FileEntry>`。UI 直接讀取；路徑切換、重新整理、排序、filter 變更才呼叫 `list_directory`。
2. **使用者輸入 → Action**：UI 控制項（分頁、欄位標題、列、路徑編輯）只產生 `Action`，等該面板繪製結束、可變借用釋放後由 `App::apply_action` 執行。
3. **鍵盤**：`App::handle_keyboard` 在本幀 UI 之前處理 `egui::Event::Key` / `Event::Text`；文字輸入框有焦點時（`ctx.egui_wants_keyboard_input()`）暫停面板快捷鍵，F1-F8 仍有效（但 Alt+F8 命令歷史優先）。Modal 或背景工作進行中時暫停所有快捷鍵。
4. **檔案操作**：
   - `start_*` 先把資料複製進 `Modal` 或直接啟動背景 Job。
   - Modal 確認後回傳 `Outcome`；`App::modal_ui` 解析成 `spawn_copy_job` / `spawn_move_*_job` / `spawn_delete_job` 或同步的小操作（建立目錄 / 檔案、多重改名）。
   - 背景工作以 `std::sync::mpsc` 傳送 `JobEvent::Progress` / `Finished`；worker 每 50 ms 節流一次進度並呼叫 `ctx.request_repaint()`；`App::poll_job` 每幀 `try_recv`，完成後刷新兩面板 active tab 並寫狀態列，錯誤開 `Message` 對話框。
5. **持久化**：`Drop for App` 呼叫 `build_config()` → `Config::save`（先試執行檔旁，不可寫再試 `%APPDATA%\RSCommander\`）。

## 4. 背景工作設計（Phase 2）

### 4.1 核心受控操作

`core/ops.rs` 提供：

```rust
pub struct JobProgress { phase, current, items_done, items_total, bytes_done, bytes_total }
pub enum OpError { Cancelled(OpReport), Io(io::Error) }
pub type ProgressFn<'a> = &'a mut dyn FnMut(&JobProgress);

execute_copy_controlled(sources, dest_dir, policy, &AtomicBool, &mut progress) -> Result<OpReport, OpError>
execute_move_to_dir_controlled(sources, dest_dir, policy, &AtomicBool, &mut progress)
move_item_controlled(src, dest, &AtomicBool, &mut progress)
delete_items_controlled(paths, &AtomicBool, &mut progress)
```

- `scan_paths` / `tree_stats` 先計算 `entries`（檔案 + 目錄）、`files`、`bytes` 作為進度總量。
- `copy_file_contents` 以 64 KiB buffer 分段讀寫，每段更新 `bytes_done`、檢查取消；取消時刪除未完成的目的檔案。
- 所有目錄 / 檔案建立完成、跳過或複製完成都會更新 `items_done`；衝突跳過也會把該子樹的 entries / bytes 計入完成量，進度條不會倒退或卡住。
- 同步 API（`execute_copy`、`move_item`、`delete_items`、`move_to_dir`）為薄包裝，內部建立 `AtomicBool::new(false)` 與 no-op progress closure，保持單元測試與其他呼叫端簡單。

### 4.2 衝突策略

```rust
pub enum ConflictPolicy {
    Overwrite,
    Skip,
    OverwriteExcept(HashSet<String>), // key = platform::path_key(dest)
}
```

- `collect_conflicts(sources, dest_dir)` 遞迴掃描目的端已存在且會被覆寫的路徑（目錄合併時檢查子項目；檔案 / 目錄型別衝突視為衝突）。
- UI 的 TransferDialog 在衝突階段對每個 conflict 顯示核取方塊（預設全勾）；「Apply choices」依勾選數量決定 `Overwrite` / `Skip` / `OverwriteExcept`（未勾選者放入 skip set）；另有「Overwrite all」「Skip all」「Cancel」。
- 編輯目標資料夾文字會清除舊的衝突清單，避免以舊路徑套用新目標。

### 4.3 取消與完成

- `BackgroundJob { kind, receiver, cancel: Arc<AtomicBool>, progress, clear_cut_on_success, started }`；`JobKind` 包含 `Copy`、`Move`、`Delete`、`Recycle`、`Extract`、`Compress`、`Sync`。Extract / Compress 分別呼叫 `archive.rs` 的 `extract_archive_selection_controlled` / `create_zip_controlled`；ZIP 列表與搜尋等唯讀工作各自在 worker 執行緒中處理。
- `job_ui` 顯示進度視窗（不可關閉、置中）：phase + current 文字、items 進度條（含百分比）、bytes 進度條、Elapsed 秒數、Cancel 按鈕。
- 按 Cancel 只設定原子旗標，狀態列顯示 `Cancelling...`；worker 在下一個檢查點回傳 `Cancelled`，UI 刷新面板（已完成的項目保留），狀態列顯示 `Copy cancelled` 等。
- 剪下貼上（`Ctrl+X` → `Ctrl+V`）的 Move 工作成功時清除內部剪貼簿，且若當初有寫入系統剪貼簿，呼叫 `clipboard_clear()`。
- 進行中再按其他會開對話框的快捷鍵 / 按鈕時，`ensure_not_busy()` 阻止並在狀態列提示。

### 4.4 平台剪貼簿（`core/platform.rs`）

- `clipboard_write_paths(paths, cut)`：
  - 建立 `DROPFILES` header（`pFiles=20`、`fWide=1`）+ UTF-16 雙 NUL 結尾路徑清單，放入 `GMEM_MOVEABLE` 的 `GlobalAlloc` 記憶體。
  - `OpenClipboard`（最多重試 10 次 × 10 ms）→ `EmptyClipboard` → `SetClipboardData(CF_HDROP, hdrop)`。
  - 另外以 `RegisterClipboardFormatW("Preferred DropEffect")` 寫入 4-byte DWORD：`DROPEFFECT_COPY=1` 或 `DROPEFFECT_MOVE=2`。
  - 成功後所有權交給系統，不 `GlobalFree`；任何錯誤路徑都會 `GlobalFree` 並 `CloseClipboard`。
- `clipboard_read_paths()`：讀 `CF_HDROP`（`DragQueryFileW` 先取數量再逐一路徑），並讀取 `Preferred DropEffect` 判斷是否為剪下（`effect & 2 != 0 && effect & 1 == 0`）。
- `clipboard_clear()`：`OpenClipboard` → `EmptyClipboard` → `CloseClipboard`。
- 應用層同時保存 `FileClipboard { paths, cut, system }`：即使系統剪貼簿被其他程式佔用而寫入失敗，程式內 Ctrl+C/X/V 仍可運作；`system` 記錄是否需在成功 paste move 後清除系統剪貼簿。

## 5. 重要行為細節

### 5.1 路徑 / 顯示

- `Tab.path` 是 `fs::canonicalize` 後、去掉 `\\?\` 前綴的絕對路徑；UNIX fallback 保留 `/`。
- `path_input` 是路徑文字框內容；導航成功或失敗都會同步回目前路徑；相對路徑相對目前面板目錄解析。
- `platform::same_path`：去掉 extended prefix、統一分隔符、忽略大小寫，用於自身防護與顯示；`is_same_or_inside` 防子樹遞迴。
- 大小寫變更改名（`a.txt` → `A.txt`）在 `move_item_controlled` 與多重改名中走暫存名稱兩階段處理，避免 Windows 大小寫不敏感問題。

### 5.2 選取與每目錄記憶

- 選取集合為 `HashSet<PathBuf>`；`..` 不可選取。
- 操作目標：選取非空 → 依列表順序取所有選取項目；否則取游標項目（`..` 除外）。
- `Tab.dir_memory: HashMap<path_key, DirMemory { cursor_name, selected }>`：離開目錄時記錄、返回時依名稱 / 路徑還原（只還原仍存在的項目）。
- filter 只影響檔案顯示，資料夾永遠顯示。

### 5.3 多重改名（`core/rename.rs`）

- `RenameRules { pattern, search, replace, case_mode, prefix, suffix, counter_start, counter_digits }`。
- `build_rename_plan(sources, rules) -> Result<Vec<RenamePlanItem>, Vec<String>>`：
  - 檔名拆分：檔案用 `file_stem` / `extension`；目錄整個名稱視為 base、extension 為空。
  - pattern token（不分大小寫）：`[N]`、`[E]`、`[C]`（補零到 digits）；未知 token 原樣保留。
  - 依序：expand → search/replace（search 非空才替換）→ case → prefix + + suffix → 非目錄且有副檔名時附加 `.ext`。
  - 驗證 `validate_item_name`；以 `path_key` 檢查計畫內重名；錯誤逐條列出（UI 顯示，Rename 按鈕停用）。
- `execute_rename_plan(plan)`：
  - 過濾 unchanged；檢查目標名稱、父資料夾存在、計畫內重名、目標已存在且不是本次來源之一（允許 A↔B 或連鎖改名）。
  - Phase 1：所有待改名項目先移到同目錄唯一暫存名 `.rscommander_tmp_<pid>_<idx>[_<n>]`。
  - Phase 2：暫存名移到最終目標；失敗時最佳努力 rollback（已完成者移回暫存名，再全部移回原來源）。

### 5.4 Modal 對話框

| Modal | 用途 | Outcome |
| --- | --- | --- |
| `Transfer` | Copy / Move 到資料夾（目標可編輯；衝突逐項核取 / Overwrite all / Skip all）；`Shift+F5` 單選時為同目錄複製改名（`rename_to` = 新名稱） | `Transfer { kind, panel, sources, dest_dir, policy, cut_after_success, rename_to }` |
| `Move` | 單項移動 / 改名（完整目標路徑可編輯；`Shift+F6` 同目錄改名） | `Move { panel, source, target, base_dir }` |
| `Mkdir` / `NewFile` | 新資料夾 / 新文字檔 | `CreateDir` / `CreateFile` |
| `Delete` | 確認刪除；`permanent` 決定回收筒或永久刪除 | `Delete { targets, permanent }` |
| `Viewer` | F3 文字 / hex 檢視 | Keep / Close |
| `SelectMask` | `+` / `-` 遮罩選取 / 取消 | `SelectMask { panel, mask, select }` |
| `QuickFilter` | Ctrl+S 設定或清除 filter | `QuickFilter { panel, mask: Option<String> }` |
| `Drives` | Alt+F1/F2 磁碟清單與剩餘空間 | `Navigate { panel, path }` |
| `Message` | 說明、屬性、錯誤訊息；Enter / Esc / OK 關閉 | Close |
| `MultiRename` | Pattern / Search / Replace / Prefix / Suffix / Case / Counter，即時預覽與驗證 | `MultiRename { panel, plan }` |
| `CommandHistory` | 命令歷史清單，點擊載入命令列 | `SetCommandLine(String)` |
| `Extract` | 從 ZIP 解壓選取項目（展開目錄、目標可編輯、衝突逐項核取） | `Extract { panel, zip_path, selections, dest_dir, policy }` |
| `Pack` | 將選取檔案 / 資料夾打包成 ZIP（路徑、Deflate / Store、覆寫警告） | `Pack { panel, zip_path, sources, compress }` |
| `Finder` | Find Files 搜尋對話框：欄位、背景搜尋狀態、結果清單與動作 | `SearchGoTo` / `SearchView`（或保持開啟） |
| `Compare` | Compare by content：並排文字 diff、行號、差異跳轉、二進位 / 過大摘要 | `Close`（或保持開啟） |
| `Sync` | Synchronize directories：背景掃描進度、差異表格、逐項 Action 循環、同步 / 重新掃描 | `Sync { left_root, right_root, tasks }` / `Close` |
| `Settings` | 設定畫面（分頁 Display / Colors）：字型名稱 / 大小 / 粗體、面板背景 / 文字 / 選取色，即時預覽 | `Settings { settings }` / `Close` |

對話框內驗證（名稱合法性、目標已存在、相同路徑、父資料夾存在、衝突）會把錯誤顯示在對話框內並保持開啟；實際 I/O 錯誤由背景工作完成事件以 `Message` 對話框回報。

### 5.5 啟動背景工作的例外處理

- `spawn_delete_job` 不在 UI 主執行緒遞迴掃描子樹：回收筒分支在 worker 執行 `ops::recycle_items_controlled`（MVP 0.12），先開啟一次 `platform::TrashBin`（Unix 只建一次垃圾桶目錄；XDG `.trashinfo` 不跟隨 symlink 並在 `rename` 失敗時清理孤兒檔），直接以頂層項目計數（不掃描子樹、不顯示空 bytes 進度條），Windows 以小批次（32 項）呼叫 `SHFileOperationW`、Unix 逐項搬移。每批前檢查取消旗標並送出目前項目名稱；取消回傳 `OpError::Cancelled(report)` 並在狀態列顯示已移走數量，已移走的項目不還原；中途 I/O 錯誤亦附帶已移走數量。批次邏輯在 `recycle_each`，接受注入的回收函式以便測試不碰真正的垃圾桶。
- 永久刪除分支使用 `delete_items_controlled`，在背景計算總量並回報 items / bytes 進度；兩個分支共用同一個 50 ms 節流進度 callback（離開 `Preparing...` 切換到第一個實際項目時立即放行，避免被節流吃掉）。
- `poll_job` 若通道提前斷開，回報 `worker ended unexpectedly`。

## 5A. ZIP 封存（Phase 3）

- `core/archive.rs` 使用 `zip::ZipArchive` / `zip::ZipWriter`（Stored / Deflate）。`is_zip_file` 以 `.zip` 副檔名或 `PK\x03\x04` magic 判斷。
- `list_archive_directory(zip_path, inner_dir)`：掃描所有 entry，依 `inner_dir`（`""` 或 `"sub/"`）切出下一層；同時處理顯式目錄 entry 與由檔案路徑推導的隱含目錄；`FileEntry.path` 使用 `zip_path.join(inner 相對路徑)` 作為虛擬路徑；時間戳以 `zip::DateTime` + `platform::local_datetime_to_system_time`（Windows：`SystemTimeToFileTime` + `GetTimeZoneInformation` bias 換算）產生 `SystemTime`；`sort_entries` 與 `post_process_archive_entries` 套用與檔案系統相同的排序 / filter。
- `Tab` 新增 `archive: Option<ArchiveLocation { zip_path, inner_dir }>`；`history` 改為 `HistoryLocation::{Fs, Archive}`；`dir_memory` key 在封存模式為 `zip:<path_key>|<inner>`。`Tab::path` 在封存模式保持 zip 所在的檔案系統資料夾（供命令列 cwd / config 儲存），`display_path()` 顯示 `zip_path\inner`。
- 進入封存：`App::open_archive_panel` → `Tab::open_archive`；離開封存根目錄：`Tab::go_up` 導回 zip 所在資料夾並把游標放在 zip 檔。`Enter` 在 `.zip` 檔案上會進入封存（`Shift+Enter` 仍交給 shell）。
- 讀取 entry：`read_archive_entry` 以正規化名稱尋找，支援 `max_bytes` 與截斷標記，供 F3 / Quick View 使用。
- 解壓：`expand_archive_selection` 將選取清單（目錄以 `/` 結尾前綴）展開為實際 entries；`extract_archive_selection_controlled` 逐 entry 處理，目錄建立、檔案以 64 KiB 分段讀寫、更新 items / bytes 進度、檢查取消；取消時移除未完成檔案；`safe_relative_path` 拒絕 `..`、絕對路徑、`:` / 磁碟代號與空路徑（zip-slip）。
- 壓縮：`collect_pack_items` 遞迴蒐集（依名稱排序、含空目錄、symlink 當一般檔案不跟隨）；`create_zip_controlled` 檢查不可把目標 zip 放在要打包的資料夾內或等於來源；使用 `SimpleFileOptions` 設定壓縮方法、Unix 權限、`large_file`（≥ 4 GiB）；取消或錯誤時關閉 writer 並刪除部分 ZIP。
- 限制：Stored / Deflate only；加密 / 7z / RAR / zstd 未支援；封存內修改操作全部拒絕（狀態列訊息）。

## 5B. Quick View（Phase 3）

- `App.quick_view: Option<QuickViewState { source_panel, target_panel, identity, preview }>`；`Ctrl+Q` 切換；目標為 `1 - active` 面板；`refresh_quick_view(ctx)` 在每幀開始時比較 identity（kind / name / size / mtime / path / archive zip mtime），改變才重建預覽。
- `QuickPreview`：`Empty(String)`、`Folder(String)`（資料夾資訊、`.zip` 根目錄摘要）、`Content(ViewerContent)`（文字 / hex / UTF-16）、`Image { texture, width, height }`。
- 圖片以 `image::load_from_memory` 解碼為 RGBA，`ctx.load_texture` 產生 `TextureHandle`；限制 24 MB、8192×8192；Quick View 面板以可用大小等比縮放。
- 封存內項目透過 `read_archive_entry` 讀取（圖片完整讀取上限 24 MB；文字上限 2 MiB），重用 `viewer::content_from_bytes` 與 `render_viewer_content_ui`。
- UI：目標面板改繪 Quick View 標頭（來源游標檔名、Close）與預覽內容；`Tab` 關閉 Quick View 並切換面板；`swap_dirs` / `swap_panels` 關閉 Quick View；`Esc` 在沒有快速搜尋 / filter 時關閉 Quick View。

## 5C. Find Files（Phase 3）

- `core/search.rs`：`SearchQuery { root, mask, contains, case_sensitive, include_subdirs, max_results, min_size, max_size, modified_after, modified_before, attributes }`；支援大小區間（B / KB / MB / GB）、修改日期區間（`YYYY-MM-DD`）或相對時間「不早於」、五項三態屬性（Directory / Hidden / Read-only / Archive / System，共用 `listing::entry_attributes`）；`search_files(query, cancel, progress) -> io::Result<SearchResult>`。
- 遞迴 `walk`：依照名稱排序子項、跳過 symlink、不跟隨目錄連結；資料夾在無內容搜尋且符合遮罩時納入結果；檔案先比對遮罩，如有 `contains` 則讀取最多 8 MB 做字串搜尋（不分大小寫時以 `to_lowercase()` 比對，行號由 haystack 前綴換行數計算，預覽取自原始文字對應行）。
- `SearchResult { matches: Vec<SearchMatch>, cancelled, truncated, dirs_scanned, files_scanned }`；`max_results` 到達時停止並標示 `truncated`。
- UI：`FinderDialog` 保存欄位、`running: Option<FinderRunning { receiver, cancel }>`、結果與選取；`start_finder_search` 開背景執行緒，每 80 ms 節流送出 `SearchProgress`；`render_finder_dialog` 每幀 `try_recv` 更新進度 / 完成結果；搜尋中視窗高度固定（底部保留 56 px「Selected」操作區）避免結果出現後按鈕被裁切；關閉或按 Escape 會設定 cancel 旗標。
- 結果操作：雙擊或 **Go to folder** → `Outcome::SearchGoTo` → `App::goto_search_result` 導覽父資料夾並設定游標；**View** → `Outcome::SearchView` → 內建 Viewer。
- 限制：只搜尋檔案系統、每檔內容 8 MB、5000 筆結果、跳過 symlink、不支援正規表示式。

## 5D. Compare by content（Phase 3）

- `core/compare.rs`：`compare_files(left, right) -> io::Result<CompareResult>`。
  - `CompareKind::{Identical, Text { rows, diff_count, format_only, ... }, Binary { first_diff_offset, left_size, right_size }, TooLarge { left_size, right_size }}`。
  - 兩檔皆 <= 4 MiB 時整檔讀入：位元組相同回 `Identical`；否則嘗試文字解碼（UTF-16 LE/BE BOM、UTF-8 BOM、UTF-8/ANSI；無 BOM 且在首 8 KiB 出現 NUL 視為二進位）。文字以 `\n` 分行並去除行尾 `\r`，使用 LCS（DP cell 上限 4,000,000；超過改用逐行對位 fallback）產生 Equal / Delete / Insert 操作，再把連續非 Equal 區段配對為 `Changed` / `LeftOnly` / `RightOnly` 的 `DiffRow`。若所有行相同但原始位元組不同（CRLF vs LF、BOM 差異）則 `format_only=true`。非文字回 `Binary` 並計算首個不同位元組 offset。
  - 任一檔 > 4 MiB 時以 64 KiB 串流比較是否位元組完全相同；相同回 `Identical`，不同回 `TooLarge`（不做逐行 diff）。
- `CompareDialog { left_path, right_path, result, diff_rows, current_diff, scroll_to }`；`diff_rows` 是 `RowKind != Equal` 的列索引；`move_diff(delta)` 循環切換差異並設定 `scroll_to`。UI 以兩個虛擬化欄位（Ln / Left / Ln / Right）顯示列，文字顏色：Changed 兩側紅、LeftOnly 左紅、RightOnly 右紅；目前差異列以 `row.set_selected` 標記，下一幀套用 `scroll_to_row`。
- 開啟來源：`App::start_compare`（Alt+C 或上方 Compare 按鈕）。以作用中面板為來源，依原版四條規則選出檔案配對：同側多選取前兩個、單選對另一側第一個選取檔、單選且另一側無選取對同名檔、無選取以游標檔對另一側同名檔（詳細設計見 5I，`pick_compare_pair`）；需為檔案系統檔案（封存不支援）。
- UI 注意：`Window` 內使用固定表格高度（400 px）與 `ui.set_min_height(540)`，避免在首幀 `available_height()` 未定時把視窗撐出畫面；按鈕在差異表格下方固定可見。

## 5E. Synchronize directories（Phase 3）

- `core/sync.rs`：
  - `SyncOptions { include_subdirs, compare_content }`、`SyncStatus::{LeftOnly, RightOnly, Different}`、`SyncAction::{Skip, CopyLeftToRight, CopyRightToLeft, DeleteLeft, DeleteRight}`。
  - `validate_sync_roots`：兩邊必須是資料夾、不得相同、不得父子巢狀（使用 `path_key` / `same_path` / `is_same_or_inside`）。
  - `scan_sync`: 遞迴蒐集兩邊檔案到 `BTreeMap<relative_key, FileInfo>`（略過 symlink、非 UTF-8 名稱；`include_subdirs=false` 只掃根目錄）；合併 key 排序比較：
    - 只有一邊 → LeftOnly / RightOnly。
    - 兩邊都有：大小不同 → Different；大小相同且 `compare_content` → 64 KiB 串流位元組比較；否則比較 mtime（2 秒容忍）→ 相同則計入 `same_files` 不列入 items。
    - 進度 `SyncProgress { phase, current, dirs_scanned, files_scanned, differences }`；取消時回傳 `SyncPlan { cancelled: true, ... }`。
  - `SyncItem::{allowed_actions, suggested_action, next_action, to_task}`：LeftOnly 可 Skip / To right / Delete left；RightOnly 可 Skip / To left / Delete right；Different 可 Skip / To right / To left；預設一側只有一邊就複製到另一邊、兩邊都有就由較新 mtime 複製（相同則 Skip）。
  - `execute_sync_controlled(left_root, right_root, tasks, cancel, progress)`: 逐項執行；複製前建立父資料夾、移除既有目標、64 KiB 串流複製、取消時刪除部分檔、完成後嘗試保留來源權限與以 `File::set_times(FileTimes)` 設定修改時間；刪除使用 `ops::remove_path`（清除唯讀、永久刪除）；回傳 `OpReport { copied_files, copied_bytes, removed, skipped }`。
- UI：`SyncDialog` 開啟後由 `render_sync_dialog` 自動呼叫 `start_sync_scan` 在背景執行緒掃描（`SyncScanEvent::Progress` / `Finished`，80 ms 節流，取消旗標）；對話框有 `Include subdirectories` / `Compare file contents (slower)`（變更會取消舊掃描並重新掃描）、`Rescan`、`Cancel scan`、`Synchronize`（把非 Skip 的 `SyncTask` 送入 `spawn_sync_job` 的 `JobKind::Sync` 背景工作）、`Close` 與 Escape（停止掃描）。表格欄位 Relative path / Left / Right / Status / Action，Action 按鈕循環允許的動作。
- 限制：空資料夾不建立 / 不刪除、symlink 略過、封存與虛擬路徑不支援、刪除永久不進回收桶、無 undo；同步完成後由 `poll_job` 重新整理左右面板。

## 5F. Compare file lists（Shift+F2）

- `core/compare.rs`：新增 `compare_file_lists(left_dir, right_dir, show_hidden) -> io::Result<FileListComparison>`（不影響既有 `compare_files`）。
  - 非遞迴讀取兩邊目前資料夾的一般檔案：資料夾與 symlink 略過、非 UTF-8 檔名略過；`show_hidden=false` 時略過 Windows 隱藏屬性檔案（與 `list_directory` 一致）；以小寫檔名為 key 放入 `BTreeMap`（Windows 檔名不分大小寫）。
  - 合併兩邊 key 排序後逐一比較：
    - 只有單邊 → `left_only` / `right_only`。
    - 兩邊都有 → 以修改時間比較（沿用 `sync::MTIME_TOLERANCE` 2 秒容忍）：較新一側放入 `left_newer` / `right_newer`。
    - 時間相同（容忍範圍內或缺少時間）→ 大小不同放入 `size_diff_same_time`（無法判斷新舊，兩邊都選取）；大小相同計入 `same_files`。
  - `FileListComparison::{left_selection_names, right_selection_names, difference_count}`：左側選取名單 = `left_only` + `left_newer` + `size_diff_same_time`；右側 = `right_only` + `right_newer` + `size_diff_same_time`（`size_diff_same_time` 以左側檔名儲存，選取時不分大小寫比對）。
- 面板：`Tab::select_files_by_names(&[String]) -> usize` 以不分大小寫的檔名集合取代目前選取（先清除舊選取；只選非資料夾項目；不在 `entries` 的檔名略過），回傳實際選取數。
- UI：`App::start_compare_lists`（`Shift+F2` 或上方 `Compare Lists (Shift+F2)` 按鈕）：
  - 任一面板在封存內 → 狀態列錯誤訊息拒絕。
  - 先 `refresh_panel` 左右面板，再以目前 `path` 與 `self.show_hidden` 呼叫 `compare_file_lists`；以結果取代兩邊原有選取。
  - 狀態列：`Compare lists: marked N left, M right (X identical)`；無差異時 `Compare lists: no differences (X identical)`。
  - 不新增 Modal；標記後可直接使用 F5 等既有操作（複製、刪除等）。
- 限制：只比較目前層級的一般檔案；被面板 filter 隱藏或不在面板 `entries` 的檔案不會被選取；沒有差異對話框、Mark newer hide same、遞迴比較；2 秒容忍可能把些微時間差視為相同。

## 5G. Shift+F5 同目錄複製改名（Phase 2 遺留，MVP 0.6）

- `core/ops.rs` 新增三個與既有複製流程平行的 API（不改變 `validate_copy` / `collect_conflicts` / `execute_copy_controlled` 的簽名與行為）：
  - `validate_copy_to(src, dest) -> io::Result<()>`：驗證把單一 `src` 複製成完整目的路徑 `dest`（可改名）。檢查來源存在、目的名稱合法（`validate_item_name`）、目的父資料夾存在、不得與來源相同（`same_path`，不分大小寫）、資料夾不得複製到自己的子樹（`is_same_or_inside`）。
  - `collect_conflicts_to(src, dest) -> Vec<PathBuf>`：重用 `collect_conflict`，列出改名後目的路徑會覆寫的項目（目的為既有資料夾時遞迴列出子項目）。
  - `execute_copy_to_controlled(src, dest, policy, cancel, progress)`：重用 `copy_item` 與 `ConflictPolicy` / 進度 / 取消機制，複製單一項目到指定目的路徑。
- App UI：
  - `handle_key` 的 `Key::F5` 分支新增 `m.shift` → `start_copy_in_place()`（Alt 優先 pack、Ctrl 優先排序，與其他 F 鍵一致）。
  - `start_copy_in_place`：封存面板拒絕（`Copying with rename inside an archive is not supported. Extract first.`）；沒有選取時沿用 `No file or folder selected to copy.`；單選時 `rename_to = Some(default_copy_name(source))`，`dest_dir` 設為來源資料夾（不顯示）；多選時 `rename_to = None`，沿用一般 Copy 對話框（目標資料夾欄位，預設來源資料夾）。
  - `default_copy_name`：檔案為 `<stem> - Copy.<ext>`（無副檔名為 `<name> - Copy`），資料夾為 `<name> - Copy`。
  - `TransferDialog.rename_to: Option<String>`：Some 表示改名模式；視窗標題 `Copy (same folder)`，欄位標籤 `New name:`，下方顯示固定的 `Folder: <來源資料夾>`；其中一個欄位變更時清除既有衝突與錯誤。
  - `validate_transfer_target` 改回傳 `(dest_dir, Option<rename_to>)`：改名模式以 `validate_item_name` + `validate_copy_to` 驗證並回傳 `(base_dir, Some(trimmed))`；一般模式沿用 `validate_copy` / `validate_move_to_dir`。
  - 按 Copy 或衝突區按鈕時，改名模式以 `collect_conflicts_to(src, dest_dir.join(name))` 建立衝突清單；衝突畫面與 `Apply choices` / `Overwrite all` / `Skip all` 重用不變。
  - `Outcome::Transfer` 新增 `rename_to: Option<String>`；`spawn_copy_job` 新增同名參數，當 `(Some(name), [src])` 時改呼叫 `execute_copy_to_controlled(src, dest_dir.join(name), ...)`，否則仍呼叫 `execute_copy_controlled`。`JobKind`、進度視窗與 `poll_job` 完成處理皆不變。
- 限制：僅單選改名；不支援封存內使用；不提供 `Rename each file separately` 或萬用字元目標名稱；多選時目標為資料夾（同目錄會因 `validate_copy` 的相同路徑檢查而提示改目標資料夾）。

## 5H. 設定畫面（MVP 0.7：字型名稱與大小；MVP 0.8 補充見下）

- 新增 `core/fonts.rs`（不依賴外部 crate）：
  - `installed_fonts()`：掃描 `%WINDIR%\Fonts` 與 `%LOCALAPPDATA%\Microsoft\Windows\Fonts` 的 `.ttf` / `.otf` / `.ttc`，以家族名稱去重並排序。
  - `family_from_font_file(path)` / `family_from_font_bytes(data)`：解析 sfnt（TrueType / OpenType / TrueType Collection）的 `name` 表，取 nameID 1（Font Family）或 nameID 16（Typographic Family）；優先 Windows 平台 + 英文（languageID 0x0409）。只讀檔頭、表格目錄與 `name` 表，不會把整個字型檔載入記憶體。
  - `find_font_file(fonts, family)`：不分大小寫由家族名稱找字型檔；`read_font_file(path)` 讀取內容。
- App UI：
  - `Modal::Settings(SettingsDialog)` + `Outcome::Settings { family, size }`；入口為工具列 `Settings (Alt+O)` 按鈕與 `Alt+O` 快捷鍵。
  - 對話框內容：`Font` 下拉清單（列出已安裝字型，含 `(built-in)` 內建字型）、`Font name` 文字欄（可手動輸入家族名稱）、`Size` 數值欄（6–48 pt）與常用尺寸按鈕（8/10/12/14/16/18/20/24）、預覽列、`OK` / `Cancel` / `Restore defaults`。
  - **即時預覽**：`apply_pending_font` 會在家族或大小改變時立刻套用；字型資料以 `SettingsDialog::font_data` 快取，避免同一家族重複讀檔。找不到字型檔時顯示 `Font not found: <name>` 且不套用。
  - `Cancel` 會還原開啟對話框前的設定（重新載入原家族字型或回到內建字型）；`OK` 透過 `App::save_config` 立即寫入 `rscommander.ini`。
- 字型套用方式（`apply_font_settings` / `install_user_font` / `install_builtin_font` / `set_text_styles`）：
  - 以 `egui::FontDefinitions` 把使用者字型插到 **Proportional** 家族最前面，後面保留內建字型（使用者字型缺字時仍有後備），等寬字型維持 egui 內建家族。
  - 字型大小以 `TextStyle::Body / Button / Small / Heading / Monospace` 縮放（比例 1 / 0.96 / 0.85 / 1.3 / 0.96）套用。
  - 啟動時即依 `rscommander.ini` 的 `font_family` / `font_size` 套用；字型已被移除時退回內建字型並在狀態列說明。
- 設定檔新增 `font_family`（空字串 = 內建字型）與 `font_size`（預設 13.0，解析時限制在 6–48）。
- 限制（MVP 0.7 當時）：只支援字型家族名稱與大小；粗體與配色於 MVP 0.8 補上（見下）。

### MVP 0.8 補充：粗體字型與 Colors 分頁

- `SettingsDialog` 改為分頁式：`SettingsTab::{Display, Colors}`。
  - **Display**：字型下拉、`Font name` 手動輸入、`Size`（6–48 pt）與常用尺寸按鈕、**Bold** 核取方塊（`Bold (use the bold face of this family)`）、預覽列。
  - **Colors**：`Panel background` / `Text color` / `Selection color` 三個不透明調色盤（`egui::color_picker::color_edit_button_srgba`）；被選取的檔案仍固定以紅色標示。
- `core/fonts.rs` 新增 `find_bold_variant(fonts, family)`：由字型 `name` 表的子家族名稱（nameID 2 / 17）找同家族粗體變體；`FontNames` 同時保存 family 與 subfamily。
- `DisplaySettings { family, size, bold, theme: ThemeSettings }`；`apply_display_settings` 同時套用字型與配色（`apply_theme` 設定 `panel_fill` / `override_text_color` 等）；原本的 `apply_pending_font` / `restore_original_font` 改為 `apply_pending_settings` / `restore_original_settings`，一次比較整組設定。
- 所選家族沒有粗體字型檔時退回一般字重並在對話框顯示 `No bold face installed for <name>; using the regular face.`。
- `Restore defaults` 重置字型、大小、粗體與配色；`Cancel` 還原開啟前的整組設定。
- `Config` 新增 `font_bold`（`0/1`）、`panel_bg` / `text_color` / `selection_color`（`rrggbb` 十六進位，空字串代表預設色）；`App` 新增 `theme: ThemeSettings` 與 `hex_to_color` / `color_to_hex` 轉換。
- 測試：`settings_dialog_sets_font_family_size_and_bold`（含寫入 `font_bold=1`）與 `settings_dialog_applies_colors_and_saves_them`（寫入 `panel_bg` / `text_color` / `selection_color`）；`config::tests::round_trips_settings` 一併驗證新欄位。

## 5I. Compare by content 多選取完整語意（MVP 0.9）

- 問題：原本 `start_compare` 只認得「兩側各單選一檔」與「作用中側單選 / 游標 + 另一側同名檔」；同側多選時會誤走游標同名，單選 + 另一側多選時會誤找同名檔而非第一個選取檔。
- `core/compare.rs` 新增純函式與型別（不依賴 UI / 面板型別）：
  - `CompareFile { name, path }`、`CursorTarget::{Empty, NotAFile, File(CompareFile)}`、`CompareSide { selected, cursor, files }`（`selected` / `files` 依面板顯示順序且只含一般檔案）。
  - `ComparePickError::{NoFileUnderCursor, CursorNotFile, NoMatchingFile(String)}`，`Display` 輸出與原本狀態列相同的字串。
  - `pick_compare_pair(left, right, active_is_left) -> Result<ComparePair, ComparePickError>` 規則（以作用中面板為來源）：
    1. 來源側選取 >= 2 → 取前兩個選取檔（第一個顯示在左欄、第二個在右欄，不參考另一側）。
    2. 來源側單選 → 另一側第一個選取檔；另一側無選取 → 另一側同名檔（`eq_ignore_ascii_case`）。
    3. 來源側單選且另一側無選取 → 同名檔（即規則 2 的後半）。
    4. 來源側無選取 → 游標檔與另一側同名檔比較（即使另一側有選取，仍只用同名檔）。
    5. 跨面板配對回傳時固定左面板在 `left`、右面板在 `right`；作用中在右側時互換。
- `panel.rs` 新增 `Tab::compare_side() -> CompareSide`：從 `entries` 過濾 `is_selectable() && !is_dir_like()`，`selected` 與 `files` 保持面板顯示順序（所以「前兩個 / 第一個被選取」是清單順序，而非按鍵先後），游標依序對應 `CursorTarget::{Empty, NotAFile, File}`。
- `app.rs::start_compare`：移除內嵌的 `single_selected` / 同名搜尋流程，改呼叫 `pick_compare_pair`；錯誤訊息透過 `ComparePickError::to_string()` 寫入狀態列，其餘 metadata 檢查、`compare_files` 與 `CompareDialog` 流程不變。
- 限制：一次只顯示一組配對（多選取只比較前兩個）；同名比對沿用 `eq_ignore_ascii_case`。

## 5J. Mark newer, hide same（MVP 0.10）

- `core/compare.rs::FileListComparison` 新增 `same_names`（相同檔的左側檔名）。
- `panel.rs::Tab.comparison: Option<HashSet<String>>`（小寫檔名）：`Some` 代表比較檢視。`set_comparison_hidden(names)` 進入並立即過濾；`install_entries`（`reload` 時）會再套用過濾，所以操作後的自動重新整理保留隱藏狀態；`apply_location`（切換目錄 / 封存 / 歷史）清除。資料夾永遠不隱藏。
- `app.rs::start_compare_lists(hide_same)`：Shift+F2 為 `false`、Ctrl+Shift+F2 與 `Hide Same` 按鈕為 `true`；先清除兩邊比較檢視再重新整理與比較。`refresh_active_panel`（F2）在任一面板處於比較檢視時呼叫 `clear_comparison_view` 恢復兩邊。
- 面板路徑列前在比較檢視時顯示紅色 `Comparison:` 標籤。

## 5K. 3D 擬物化圖示（MVP 0.10）

- `src/icons.rs`：`Canvas`（預乘 alpha 浮點畫布）+ SDF 基本形（圓角矩形、圓、橢圓、膠囊線段、任意多邊形）+ 漸層 / 光澤 / 柔和陰影 / 描邊；設計座標 64 x 64。
- `Icon` 列舉 15 種；`icon_for_extension(ext)` 依副檔名對應；`IconSet::new(ctx)` 啟動時畫成 64 px 貼圖（Linear + mipmap）；`IconSet::paint` 畫在檔案列表（20 px，列高 24），隱藏檔降低 alpha、symlink 疊上 `LinkBadge`；`IconSet::image` 給按鈕使用（磁碟機按鈕）。
- `app_icon_rgba(size)` 產生未預乘的 RGBA，`main.rs` 以 `ViewportBuilder::with_icon` 設為視窗 / Dock 圖示。

## 5L. macOS / Unix 平台層（MVP 0.10）

- `core/platform.rs::unix_impl`：`format_local_datetime`（`localtime_r`）、`local_datetime_to_system_time`（`mktime`）、`free_space`（`statvfs`）、`drives`（`/` + `/Volumes/*` 等，略過與 `/` 同一裝置的開機磁碟連結）、`open_file`（`open` / `xdg-open`）、`recycle_paths`（`~/.Trash`；XDG Trash 另寫 `.trashinfo`；`EXDEV` 轉為可讀錯誤）、macOS 檔案剪貼簿（`osascript -l JavaScript` 讀寫 NSPasteboard 的 file URL）。
- 共用：`edit_file`（F4 / Shift+F4）、`path_key` 依平台決定分隔字元與大小寫（Windows / macOS 不分大小寫）。
- `core/listing.rs`：Unix 上點開頭與 `UF_HIDDEN` 視為隱藏、無擁有者寫入權限視為唯讀、symlink 加 `REPARSE_POINT`。
- `core/config.rs::user_path` 依平台選擇設定檔 fallback 目錄；`core/fonts.rs::font_directories` 加入 macOS / Linux 字型目錄。
- `Cargo.toml`：`[target.'cfg(unix)'.dependencies] libc = "0.2"`。

## 5M. 擬物化工具列（MVP 0.10）

- `src/skin.rs`：
  - `gradient_shape(rect, radius, stops)`：以 `epaint::Mesh` 沿 y 取樣（圓角處加密）產生左右頂點、逐點內插顏色，畫出多段垂直漸層的圓角矩形；描邊另以 `rect_stroke` 提供抗鋸齒。
  - `bar_button(ui, icons, icon, text, Tone, a11y)`：iOS 5 光澤按鈕（`Tone::{Silver, Blue, Red, Green}`），含底部白色刻痕、上緣高光、按下反轉漸層、文字陰影；`text` 為空時只顯示圖示。
  - `tool_item(ui, icons, icon, label, a11y)`：大圖示 + 浮雕文字的工具列項目。
  - `with_toolbar_background(ui, margin, top_edge, content)`：先 `painter.add(Shape::Noop)` 保留繪圖順序，內容排版後再 `painter.set` 填入金屬背景，背景才會位於按鈕下方。
  - `header_shape` / `selection_shape` / `separator`：欄位標題、游標列玻璃藍、立體分隔線。
  - 自訂元件以 `response.widget_info(WidgetInfo::labeled(Role::Button, ..., a11y))` 提供無障礙標籤，`egui_kittest` 可用原本的按鈕名稱查詢。
- `src/icons.rs`：`Canvas::transformed` 支援平移 / 縮放以重用既有圖示（小頁面、徽章）；新增 26 個工具列圖示（`draw_tool_icon`）。
- `app.rs`：`top_summary_ui` / `bottom_ui`（`bottom_bar_contents`）以圖示 enum 回報點擊再分派動作；頂部 / 底部 Panel 的 Frame 不再填色。

## 5N. 擬物化對話框與狀態列（MVP 0.11）

- `src/skin.rs` 新增不需 `IconSet` 的對話框元件（`bar_button` 改為共用內部 `glossy_button`）：
  - `button(ui, text)` / `button_tone(ui, text, Tone)` / `enabled_button(ui, enabled, text, Tone)`：取代 `ui.button` 與 `ui.add_enabled(.., Button::new(..))`；文字即無障礙標籤，測試仍以 `get_by_role_and_label(Role::Button, "Copy")` 查詢。停用透過 `add_enabled_ui`，不會回報點擊。
  - `checkbox(ui, &mut bool, text)`：銀色光澤方塊、勾選為藍色 + 白色勾號；點擊切換並 `mark_changed`，`WidgetInfo::selected(Role::CheckBox, ..)`。
  - `field(ui, TextEdit)` / `field_sized(ui, size, TextEdit)`：加入 TextEdit 後疊上 `inset_overlay`（上緣 4 px 內陰影、灰色描邊、下緣白色反光）。
  - `status_bar(ui, text, color)`：內凹淺灰漸層長條 + 浮雕文字（`Role::Label`）。
- `app.rs`：所有對話框按鈕 / 核取方塊 / 文字框、路徑列、命令列、底部 Hidden / Folders first、狀態列改用上述元件；主要動作（OK、Copy / Move 標題按鈕、Create、Create and edit、Apply、Apply choices、Select matching、Extract、Pack、Search、Rename、Synchronize）為 `Tone::Blue`，Delete / Delete permanently 為 `Tone::Red`。
- 清單內的無框按鈕（磁碟清單、命令歷史、面板分頁）、ComboBox、DragValue、分頁切換標籤維持 egui 預設。
- 測試注意：光澤按鈕較高，對話框視窗自動調整尺寸需要更多幀；`shift_f5_validates_new_name_and_handles_conflict` 在點 `Overwrite all` 前多跑 4 幀。

## 5O. 多語系（i18n）

- 新模組 `src/i18n/`：`mod.rs`（`Language`、`set_language` / `language`、`tr` / `translate`、`fill`、`tr!` 巨集）與 `zh_tw.rs`（繁中對照表 `ENTRIES`）。
- 原始碼中的英文字串就是 key：`tr!("Cancel")` 回傳 `&'static str`；`tr!("Copied {} file(s)", n)` 先翻譯樣板再以 `{}` 依序代入，回傳 `String`。譯文必須保留相同數量的 `{}`（不支援 `{:.0}` 等格式規格，需要時先 `format!` 成字串再當參數）。查無譯文時退回英文。
- 目前語言是全域 `AtomicU8`（背景工作執行緒產生的訊息也跟著語言走）；`App::new_with_config` 讀完設定檔就先 `set_language`，`apply_display_settings` 也會套用，所以設定畫面選語言時即時預覽、Cancel 還原。
- 翻譯範圍：`app.rs`、`panel.rs`、`viewer.rs` 與 core 中會顯示給使用者的錯誤 / 進度訊息。不翻譯：檔名（`X - Copy`、`archive.zip`、`New Folder` 除外的預設檔名）、內部 id、編碼名稱、`<DIR>`。
- F1 說明全文是 `app::HELP_TEXT` 常數，以 `i18n::tr(HELP_TEXT)` 翻譯。
- CJK 字形由 eframe `system_fonts` 的系統字型 fallback 提供，不另外內嵌字型。
- 測試：`i18n::tests::every_source_string_is_translated` 掃描 `src/` 的所有 `tr!("...")`，缺譯文即失敗；另檢查 `{}` 數量一致與 key 不重複。UI 測試一律在英文下執行（kittest 缺字政策是 Panic，且語言是全域狀態，測試不要切換成中文）。
- 新增語言：在 `Language` 加列舉值與代碼、新增對照表檔並在 `table()` 接上。

## 6. 設定檔格式

`rscommander.ini` 為 UTF-8 `key=value` 文字：

```ini
show_hidden=1
dirs_first=1
window_width=1200.0
window_height=760.0
left_active=0
right_active=0
left_tab=C:\Work
left_tab_sort=name:asc
left_tab_filter=
right_tab=D:\Data
right_tab_sort=size:desc
right_tab_filter=*.iso
font_family=Consolas
font_size=14.0
font_bold=0
panel_bg=ececec
text_color=141414
selection_color=0078d7
language=zh-TW
command=notepad.exe
```

- `left_tab` / `right_tab` 可重複，順序即分頁順序；每個 tab 後接 `*_sort`、`*_filter`。
- `font_family` 為空字串時使用 egui 內建字型；`font_size` 為字型大小（點），解析時限制在 6–48，預設 13.0。
- `font_bold` 為 `0/1`（或 `false/true`），預設 0；`panel_bg` / `text_color` / `selection_color` 為 `rrggbb` 十六進位色碼，空字串或格式不正確時使用預設配色。
- `language` 為介面語言代碼（`en` / `zh-TW`），未設定或不認得時為英文。
- 值中的 `=` 保留（只以第一個 `=` 分割）；換行替換為空白。
- 先讀執行檔旁 `rscommander.ini`，不存在再讀 `%APPDATA%\RSCommander\rscommander.ini`；儲存先試可攜式路徑，失敗才 fallback。
- 與 Total Commander 的 `wincmd.ini` 欄位不同；未來可加 importer。

## 7. 測試策略

目前 114 個測試（`cargo test`）。以下為 MVP 0.9 時的 70 個；後續 MVP 0.10～0.12 陸續新增跨平台屬性、圖示、擬物化介面、設定與快速鍵、Quick View、Find Files 進階篩選，以及回收筒批次進度 / 取消（`ops::tests::recycle_reports_progress_and_stops_on_cancel`）與 Unix 垃圾桶 symlink / `.trashinfo` 清理測試（`platform::tests::unix_trash_bin_handles_broken_symlink_and_cleans_orphan_trashinfo`）：

- **核心 / 面板 / 檢視器 50 個**：
  - `wildcard`：`*` `?`、大小寫、`;` 多遮罩、`*.*`、star backtracking。
  - `listing`：排序、filter 只濾檔案保留資料夾。
  - `ops`：複製 / 衝突 Skip / Overwrite / OverwriteExcept、自身複製拒絕、遞迴目錄、禁止複製進子目錄、受控複製進度 / 預先取消、單檔改名複製（`validate_copy_to` / `collect_conflicts_to` / `execute_copy_to_controlled`：新名稱、衝突 Skip / Overwrite、同名與非法字元拒絕、不存在的目標資料夾、資料夾改名與禁止複製進子樹）、刪除唯讀樹含進度、移動改名、目標存在拒絕、多項移動 Skip / Overwrite、建目錄建檔與非法名稱。
  - `rename`：pattern token / 計數器、search/replace/case/prefix/suffix、非法與重名拒絕、A↔B 兩階段交換。
  - `config`：round-trip（含字型、粗體與配色欄位）、損壞輸入 fallback、字型大小限制與預設家族。
  - `fonts`（`core/fonts.rs`）：由記憶體解析 `name` 表取得家族與子家族（粗體）名稱、損壞 / 截斷資料回傳 None、掃描目錄只收字型檔並可由家族名稱（不分大小寫）找到檔案。
  - `panel`：導覽歷史、選取 / 遮罩 / 反選 / quick search、排序 / filter、每目錄游標與選取記憶。
  - `viewer`：UTF-8 文字、二進位 hex。
  - `archive`：pack Stored / Deflate、列表 / 隱含與空目錄 / 時間、entry 讀取與截斷、目錄選取展開與衝突、進度 / 取消（移除部分 ZIP 與部分目的檔）、zip-slip 與禁止在來源內建封存。
  - `search`：遮罩遞迴、內容大小寫 / 行號 / 預覽、進度 / 取消 / 截斷 / 不存在的 root。
  - `compare`：相同 / 文字 diff / 換行格式差異、UTF-16、二進位 offset、>4 MiB 檔案分類；Compare file lists 分類（只在單邊 / 左右較新 / 同時間大小不同 / 大小寫 / 2 秒容忍 / 忽略資料夾 / 不存在目錄錯誤）；Compare by content 選取配對（同側多選取前兩個、單選對目標第一個選取檔、同名 fallback、游標 fallback、`CursorNotFile` / `NoFileUnderCursor` / `NoMatchingFile` 錯誤與訊息）。
  - `sync`：目錄掃描（子資料夾 / 內容模式 / 統計）、動作建議與循環、執行複製 / 刪除 / 保留 mtime / 取消 / 進度、根目錄驗證。
  - `panel`：另有 ZIP 封存瀏覽 / 歷史 / 游標記憶 / filter / 排序。
- **UI 流程 18 個（`egui_kittest` 無頭）**：
  - `f5_copy_runs_as_background_job`：按 F5 → 對話框 → 按 Copy → 等待背景工作完成 → 檔案出現在右面板。
  - `shift_f5_copies_to_new_name_in_same_folder`：單選 → Shift+F5 → 確認同目錄改名模式與預設 `a - Copy.txt` → 改成自訂名稱 → Copy → 新檔出現在左面板、原檔保留、右面板不變。
  - `shift_f5_validates_new_name_and_handles_conflict`：與來源同名（不分大小寫）與非法字元顯示對話框錯誤；目標已存在顯示衝突清單 → Overwrite all 覆寫既有檔。
  - `shift_f5_multiple_selection_uses_folder_mode`：多選 → Shift+F5 → `rename_to` 為 None、目標欄位為來源資料夾、Cancel 關閉。
  - `f6_moves_multiple_selected_items`：多選 → F6 → Move 對話框 → 背景移動完成。
  - `copy_conflict_dialog_skips_unchecked_items`：衝突清單個別取消勾選 → Apply choices → 只覆寫勾選項目。
  - `multi_rename_dialog_renames_selection`：Ctrl+M → 設定 pattern / case / digits → Rename → 檔案改名成功。
  - `cut_and_paste_moves_files_and_clears_clipboard`：內部剪下剪貼簿 → 切換面板 → Ctrl+V → Move → 檔案移動且剪貼簿清除（測試用 `system: false` 避免動到真實系統剪貼簿）。
  - `zip_archive_browse_extract_and_pack_via_ui`：Enter 進入 ZIP → 進入子目錄 → F5 Extract → 背景解壓完成；Alt+F5 Pack 產生 ZIP。
  - `quick_view_previews_text_and_image_and_toggles`：Ctrl+Q 文字預覽 → 游標移到 PNG 變成圖片預覽 → Ctrl+Q 關閉。
  - `find_files_ui_searches_content_and_goes_to_result`：Finder 欄位內容搜尋 → 結果數 / 行號 / 預覽 → Go to folder 導覽與游標定位。
  - `compare_by_content_dialog_shows_diff_and_navigates`：Compare 按鈕 → 並排 diff 狀態 → Next difference → Close。
  - `compare_by_content_multiple_selection_uses_first_two`：左側依顯示順序選取三檔（刻意非按鍵順序）→ Compare → 比較前兩個選取檔（a.txt 與 b.txt）。
  - `compare_by_content_single_selection_uses_first_target_selection`：左側單選 only.txt、右側多選 first.txt / second.txt（右側另有同名 only.txt）→ Compare → 比較 only.txt 與第一個選取檔 first.txt，而非同名檔。
  - `sync_dirs_dialog_scans_and_synchronizes_via_ui`：Sync Dirs → 背景掃描完成（差異數 / 相同數）→ 設定複製 / 刪除動作 → Synchronize 背景工作 → 檔案同步與狀態列。
  - `compare_file_lists_marks_newer_and_missing_and_copies_marked`：Shift+F2 → 左右面板選取只在單邊 / 較新 / 同時間大小不同檔案（取代舊選取、狀態列摘要）→ F5 Copy → Overwrite all → 只複製被標記檔案。
  - `settings_dialog_sets_font_family_size_and_bold`：Alt+O → 設定對話框開啟（預設內建字型 / 13 pt / 非粗體、列出已安裝字型）→ 輸入不存在的字型名稱顯示錯誤且不關閉 → 改選有效字型並調整大小與粗體 → OK → 設定值寫入 `rscommander.ini`（`font_family` / `font_size` / `font_bold`）；再開後 Cancel 不改動已存設定。
  - `settings_dialog_applies_colors_and_saves_them`：Alt+O → Colors 分頁設定三個顏色 → OK → `App::theme` 更新且 `panel_bg` / `text_color` / `selection_color` 寫入 `rscommander.ini`。
- 另有 `app` 命令列參數與相對路徑解析、系統剪貼簿 round-trip 曾以臨時 example 手動驗證（已移除該 example；不放入自動測試以免更動使用者剪貼簿）。
- 實機煙霧測試：release / debug 建置可啟動，視窗標題 `RSCommander`、Responding=True，正常關閉寫出 `rscommander.ini`。

## 8. 路線圖

### Phase 1（已完成，MVP 0.1）
雙面板、分頁、目錄瀏覽 / 歷史、排序 / filter / 選取、複製 / 移動 / 刪除 / 新建、內建檢視器、命令列、設定持久化、CJK fallback、單元測試。

### Phase 2（已完成，MVP 0.2）
- 背景執行緒檔案操作 + 進度視窗 + 取消。
- 多選 F6 移動 / 批次改名（`Ctrl+M` 多重改名工具）。
- 衝突逐項核取 / 全部覆寫 / 全部略過。
- 檔案剪貼簿 `Ctrl+C/X/V`（`CF_HDROP` + `Preferred DropEffect` + 內部狀態）。
- 每目錄游標與選取記憶；命令歷史 UI；`Shift+F6` 同目錄改名與大小寫變更。

**Phase 2 剩餘小項（可隨時補）**：
- 每目錄精確捲動位置記憶。
- 關閉視窗前的進行中工作確認；工作佇列。
- ~~回收筒的更細進度 / 取消~~（MVP 0.12 以逐項移動完成；單一項目內部的進度 / 取消仍需 `IFileOperation`）。
- 與其他應用更完整的剪貼簿格式互通（例如拖放來源、`FileNameW`）。

> `Shift+F5` 同目錄複製改名（Phase 2 遺留）已於 MVP 0.6 補上，見 5G 節。

### Phase 3（進行中，MVP 0.6 完成 ZIP / Quick View / Find Files / Compare / Sync / Compare file lists；MVP 0.8 補設定畫面粗體與配色；MVP 0.9 完成 Compare by content 多選取完整語意）
已完成：
- **ZIP 封存**：面板內瀏覽（唯讀）、F3 檢視 entry、F5 背景解壓（衝突逐項、進度、取消、zip-slip 防護）、Alt+F5 背景打包（Deflate / Store、進度、取消）。
- **Quick View（Ctrl+Q）**：另一面板預覽文字 / UTF-16 / hex / 圖片 / 資料夾 / ZIP 摘要；封存內項目可預覽。
- **Find Files（Alt+F7）**：名稱遮罩 + 內容文字搜尋、背景進度 / 取消、結果清單、Go to folder / View。

已完成（續）：
- **Compare by content（Alt+C）**：位元組相等檢查、UTF-8/UTF-16 文字並排 LCS diff、差異列循環跳轉、換行格式差異提示、二進位首個差異 offset、>4 MiB 檔案摘要；選取配對依原版四條規則（同側多選取前兩個、單選對目標第一個選取檔、單選 / 游標對同名檔，見 5I）。
- **Synchronize directories（Alt+S）**：背景掃描（可取消）、Left only / Right only / Different 分類、Compare file contents 選項、逐項 Action 循環、背景同步（複製 / 刪除、進度、取消、保留 mtime）、重新整理面板。
- **Compare file lists（Shift+F2）**：非遞迴比較左右目前資料夾；標記只在單邊存在、較新（2 秒容忍）或同時間但大小不同的檔案，取代既有選取並在狀態列摘要；可接續 F5 等既有操作。

Phase 3 剩餘：
- 設定畫面擴充：原版 `Configuration` 分類還有滑鼠、螢幕模式、按鈕列、字型集（font set）等分頁；目前完成 Display（字型名稱 / 大小 / 粗體）與 Colors（面板背景 / 文字 / 選取色）。
- 7z / RAR / zstd / LZMA 解壓（純 Rust crate 或系統工具）；加密 ZIP 密碼輸入。
- Quick View 獨立 Lister 視窗、文字編碼切換、換行 / 搜尋；音訊 / 影片 / PDF 預覽（可透過外掛或外部工具）。
- Find Files 進階條件（日期 / 大小 / 屬性）、Feed to listbox（虛擬結果面板）、多檔內容編碼偵測。
- Shell icon / 縮圖載入、自訂欄位（EXIF、版本資源等）。

### Phase 4（Total Commander 生態相容）
- 讀取 `wincmd.ini` 常用欄位、按鈕列 `.bar` / `.br2`、icon library `.icl`。
- WLX / WCX / WFX / WDX plugin ABI（先以 `mdview` / `MarkdownLister` 與文件對照）。
- 目錄熱清單（`Ctrl+D`）、View Modes / Custom Column Views。
- FTP / SFTP 連線、傳輸管理員。
- 更多鍵盤對應（數字鍵台 `*` 反選、`Alt+Shift+Enter` 遞迴統計目錄大小、`Shift+Enter` 經 shell 執行）。

### Phase 5（品質與發佈）
- 視覺回歸 / 更多 `egui_kittest` 流程測試（取消、錯誤對話框、歷史）。
- 長路徑（`\\?\`）完整支援、junction / symlink 操作、NTFS ACL 顯示。
- 百萬檔案目錄效能、非同步 icon / metadata。
- 安裝程式 / 可攜式封裝、多語系字串表（繁中 / 英）。
