# RSCommander Handoff

> 更新時間：2026-12-27，已升版至 **0.15.0**（GitHub Release 目前只附 macOS arm64）。相較 0.14.0 完成 **18 項基本檔案管理功能**（見第 4 節清單）與**欄位標題點擊／自動調寬修正**。0.14.0 相較 0.13.0 完成 **遠端連線（FTP / FTPS / SFTP / SMB）**（`suppaftp` + `russh` + `russh-sftp` + `smb2`／系統原生掛載，含連線管理員、SFTP 主機金鑰核對、續傳、記憶體憑證不落盤、虛擬遠端面板瀏覽、背景佇列上傳下載與 F3 預覽）、**Background Transfer Manager（背景作業佇列）**、**系統選單列／系統匣（Windows / macOS / Linux）／Linux 全域選單**、**內建 RAR 讀取與加密 ZIP / 7z**、**PDF 與 Office 文件預覽（Quick View / Lister）**、**面板與磁碟列自動更新**、**Linux 檔案剪貼簿**、**差異清單（Alt+Shift+C）**、**分頁滑鼠拖放**、**複製與移動覆寫安全**與**全相依套件升級**。下一個任務建議見第 4 節。
> 專案根目錄：macOS `/Users/tenyi/Projects/RSCommander`；最近一個 session 在 Windows `D:\Git\RSCommander`（git repo，main 分支）；Linux（Omarchy / Hyprland）為 `/home/tenyi/Projects/RSCommander`。
> 使用者語言：繁體中文；文件與回覆用繁中，UI 原始字串用英文（同時是翻譯 key）且避免非 ASCII 裝飾字元；繁中譯文在 `src/i18n/zh_tw.rs`。

## 1. 專案目標與限制

- 以 **Rust** 乾淨室重製 Total Commander 風格的雙面板檔案管理器；現在同時支援 Windows 與 macOS。
- 不複製原版二進位、圖示、語言檔、CHM 內容；只依功能規格、公開慣例與隨附文件重建。高解析工具列與 App 圖示素材為自製生成並內嵌於 `assets/icons/`，其餘圖示由 `src/icons.rs` 程式繪製。
- 未經使用者要求不要執行原版 `TOTALCMD64.EXE`。
- Clean-room 分析證據（`.analysis/`）只存在 Windows 那台機器，macOS 上沒有；`.gitignore` 已排除。
- UI 原始字串只用 ASCII（繁中譯文不受限，但 UI 測試要在英文下跑）；避免 `↑ ← → ▲ ▼ • … —` 等字元，否則 `egui_kittest` 預設字型缺 glyph 會 panic。
- 封存格式策略：**RAR** 的壓縮與加密只透過外部 `rar` 執行（`unrar-rs` 的 unRAR 條款禁止用來製作 RAR 壓縮程式）；瀏覽與解壓由使用者選擇內建 `unrar-rs`（預設）或外部 `unrar`/`rar`。**ZIP / 7z** 等開放格式直接使用 Rust 套件實作。散布二進位時要附上 `licenses/unrar-rs.txt`。
- 圖形後端是 `wgpu`。
- 使用者偏好的視覺風格：**3D 寫實 / iOS 5 擬物化**。

## 2. 目前狀態

- 版本：`Cargo.toml` = **0.15.1**（edition 2024）；UI 狀態列顯示 `RSCommander 0.15.1`。
- 測試：目前版本在 Windows 為 **425** passed（2026-12-27，已含線上檢查更新與 App 內下載 SHA-256 驗證、雙擊分隔線還原標題、18 項基本檔案管理功能補強）；macOS **425** passed（2026-12-27，`0.15.0`）；Linux **438** passed（2026-12-26，`0.14.0`，尚未重跑）。`cargo fmt --check` 與 `cargo clippy --all-targets`（含 `--no-default-features`）零警告。
- 沒有 CI：GitHub Actions 常分配不到 macOS 執行機，已移除 `.github/workflows/ci.yml`（可從 git 歷史取回）。改動平台相關程式碼後，要自行在三個平台各跑一次第 6 節的檢查。
- 打包：`./scripts/package_macos.sh` 與 `./scripts/install_macos.sh` 可建置並安裝 `RSCommander.app`；Linux 提供 `./scripts/install_linux.sh`，並已於本機建置打包 `v0.14.0` Linux `x86_64` Release。
- Git：工作都在 `main` 上，且已全部 push 到 `origin/main`（含 `v0.15.0` tag 與 GitHub Release）。先前已合併 SMB 連線、`fix/safe-overwrite`、`chore/update-deps`、`feat/remote-ftp-sftp`、`feat/background-transfer-manager` 等分支。
- 未 commit（刻意）：`.gitignore` 排除的 `.projectmem/` 與 `.codegraph/` 資料夾。新工作請先開分支再改。

## 3. 近期已完成

### 0.15.0 升版（2026-12-27）

- 納入 18 項基本檔案管理功能（第 4 節清單）、欄位標題整格點擊排序，以及雙擊分隔線可還原被截斷標題的修正。
- 於 macOS arm64 建置並發布 GitHub Release `v0.15.0`；Windows 與 Linux 版尚未建置上傳。

### 0.14.0 升版與 SMB 遠端連線（2026-12-26）

- **SMB 遠端連線（`src/core/smb_native.rs`、`src/core/remote.rs`、`src/dialogs/remote.rs`、`src/app.rs`）**：支援 `smb://` 網址解析與連線管理員設定，優先使用系統原生掛載（Linux GVFS/`/proc/mounts`、Windows UNC、macOS `/Volumes`），不適用或不可用時自動退回內建純 Rust `smb2` 連線；並修正 Windows 原生 UNC 忽略指定帳號的問題。
- **0.14.0 釋出**：版本升至 `0.14.0`，同步三語 README、`Handoff.md` 與狀態列字串，於 Linux `x86_64` 建置打包並發布 GitHub Release `v0.14.0`（附 `LICENSE`、`licenses/unrar-rs.txt`、`licenses/foxit-fonts.txt` 與 `SHA256SUMS.txt`）。

### 相依套件全面升級（2026-12-25，`chore/update-deps`）

- 直接相依全部升到最新版：`zip` 9.10.1、`eframe`／`egui_extras`／`egui_kittest` 0.38.1、`egui_commonmark` 0.27（vendor 行高修補已移植）、`resvg` 0.51、`sevenz-rust2` 0.30、`russh` 0.67.1、`unrar-rs` 0.16.15、`muda` 0.22、`tray-icon` 0.29、`zbus` 6、`x11rb` 0.14、`windows`／`windows-core` 0.101。
- RustSec 漏洞公告已全部消除；只剩 `zvariant`、`zvariant_derive`、`zbus_names` 三則停止維護通知，由其他套件間接引入。
- 7z 的隨機 IV 改由 `sevenz-rust2` 為每個檔案與檔頭產生。`narrow_window_keeps_right_panel_inside` 改為比較左右欄位的距離，不再依賴 egui 的內距。
- 驗證：Linux 測試全部通過，並在隔離的 headless sway 確認主畫面、Markdown／Mermaid 預覽與 ZIP 瀏覽。Windows 已實機通過 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test --offline`（388 passed）、`cargo build --release --offline` 與 Release 煙霧測試（實機桌面操作尚未驗證）。macOS（`aarch64-apple-darwin`）目前僅在 Linux 上交叉執行 `cargo clippy --all-targets` 零警告，**測試與實機操作還沒跑**。

### 複製與移動的覆寫安全（2026-12-25，`fix/safe-overwrite`）

- **修正覆寫失敗或取消時遺失目的端原檔**（`src/core/ops.rs`）：原本先刪除舊檔才複製。現在 `copy_file_contents` 先寫入同資料夾的暫存檔（`.rscommander-<pid>-<n>.tmp`），完整後才取代；檔案與資料夾互相取代時，由 `replace_existing_with` 把舊項目改名放到一旁，失敗就還原。連還原都失敗時，錯誤訊息會列出舊項目保留的路徑。跨磁碟移動在複製全部成功後才刪除來源。
- **修正來源與目的為同一項目時刪掉來源**：在目的欄輸入指向同一資料夾的 symlink 路徑並確認覆寫，來源會消失。新增 `platform::is_same_entry`，Unix 比對裝置與 inode，Windows 比對解析後的上層路徑與檔名。
- **複製與跨磁碟移動保留檔案的修改時間**。
- 限制：覆寫時新舊兩份會暫時並存，需要較多空間；資料夾本身的修改時間不保留；程式被強制結束時可能留下暫存檔。
- 驗證：Linux 與 Windows 皆通過 `cargo fmt --check`、`cargo clippy --all-targets` 與全部測試；Windows 已驗證唯讀目標取代並補上目錄 Junction 的 `is_same_entry`／`is_same_or_inside` 與覆寫安全測試（`windows_junction_is_same_entry_and_inside_check`、`same_folder_through_symlink_never_loses_the_source`，分支 `test/windows-junction-same-entry`）。**macOS 尚未編譯或測試**。

### Windows 系統匣圖示、IFileOperation 回收筒細部進度／即時取消與二進位 fixture 修正（2026-12-25）

- **Windows 系統匣圖示（`src/tray.rs`、`src/app.rs`、`src/settings_ui.rs`、`Cargo.toml`）**：
  - 於 Windows 啟用 `tray-icon` + `muda` 通知區域圖示（`Shell_NotifyIconW`，不使用固定 GUID 以免未簽章執行檔換路徑後註冊失敗）；右鍵顯示原生彈出選單，左鍵放開或左鍵雙擊透過 `TrayIconEvent` 還原並聚焦主視窗。
  - 「設定 → 一般 → 介面配置」於 Windows 顯示「顯示系統匣圖示」開關，並在儲存設定後即時同步系統匣的開關狀態、App Icon 樣式與選單語系（Windows / macOS / Linux 共用 `sync_tray_after_settings`）。
  - `reveal_main_window` 同時檢查 `viewport().minimized == Some(true)` 與 `visible() == Some(false)`，確保 Windows 最小化狀態下從系統匣觸發指令也能還原視窗。
- **Windows 資源回收筒 `IFileOperation`（`src/core/platform.rs`、`src/core/ops.rs`、`src/app.rs`、`Cargo.toml`）**：
  - 以 COM `IFileOperation` + `IFileOperationProgressSink`（`windows 0.62` / `windows-core 0.62`）取代 `SHFileOperationW`，以 `FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOFX_EARLYFAILURE` 執行（無法進回收筒時回報錯誤，絕不靜默永久刪除）。
  - 透過 `UpdateProgress`、`PreDeleteItem` 與 `PostDeleteItem` 即時回報單一大型資料夾內細部進度（`JobProgress::work_ratio`，於進度視窗顯示 `0/1 items (45%)`）與目前處理項目；於回呼內檢查暫停閘門與取消旗標並立刻回傳 `COPYENGINE_E_USER_CANCELLED` 中斷操作。
  - 新增單元測試與 COM 實機測試（於首次回呼即取消，確認資料夾原封不動、不污染真實回收筒）及 `egui_kittest` UI 測試。
- **Windows `.gitattributes`**：新增 `tests/fixtures/** binary`，避免 Windows `core.autocrlf=true` 將 `tests/fixtures/documents/encrypted.pdf` 做 `LF -> CRLF` 轉換導致測試失敗。
- 以上改動已於 Windows 通過 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings` 與 `cargo test`；macOS 也已通過相同檢查（390 個測試），Linux 尚未重新編譯確認。

### Linux 實機操作驗證（2026-12-25）

在隔離的 headless sway 中操作除錯版 App，以模擬鍵盤輸入；沒有測滑鼠。

- **通過**：磁碟列在掛載與卸載後自動更新（以獨立 mount namespace 掛載 tmpfs，不是實體隨身碟）；主視窗隱藏時佇列自動接續第二筆；DOCX、XLSX、PDF 預覽與加密 PDF 的密碼提示；英文刪除訊息顯示 Trash 並移入垃圾桶；外部 `unrar` 讀取檔案參照；從 Folio 剪下後移動；X11 視窗的 Ctrl+C／X／V（Ctrl 以 XKB 狀態模擬）。
- **已修正：主視窗在別的工作區時關閉檢視器，會留下黑色空白視窗**（Wayland）。eframe 在檢視器還看得見時，仍會跑隱藏主視窗的 UI；`ListerHandle::release` 因此早於檢視器的最後一輪執行，把視窗接回主視窗名下，之後主視窗不再重繪，就沒有人移除它。現在 `release` 會等檢視器跑完最後一輪（`DetachState`），檢視器也被隱藏時 0.5 秒後才由主視窗接手。修正後以 Esc 與 compositor 關閉各測兩次都通過；macOS 複測通過（見下一節），X11 與 Windows 未測。
- **待查：工具列第二排變成黑色**。視窗縮到半寬時出現過一次，持續到該次執行結束；重啟後連試 5 次沒有重現。
- **未測**：加密 PDF 輸入密碼後的畫面（密碼欄沒有自動取得焦點，模擬輸入沒進去）。

### macOS 實機操作與視窗修正（2026-12-25，`fix/lister-blank-window`）

- **畫面操作通過**：RAR（內建與外部模式的瀏覽、F3、F5 解壓；內建模式的加密檔名詢問密碼）、原生選單列、系統匣、獨立 Lister、跨磁碟區丟垃圾桶與 Finder「還原」。
- **外部 RAR**：`unrar p` 對檔案參照（`rar -oi`）印出空內容且結束碼為 0，所以改由內建模式取得內容。此情況只有測試與命令列驗證，沒有在畫面上操作。
- **檢視器關閉後留下空白視窗（所有平台都可能發生）**：`detach` 讓子視窗的父視窗成為自己，主視窗恢復後 egui 不會移除它。現在由 `ListerHandle::release` 登記回主視窗名下再移除。
- **主視窗最小化或完全被遮住時**，eframe 只呼叫 `App::logic`，不呼叫 `App::ui`。佇列接續、關閉確認與選單／系統匣事件已移到 `logic`；新增背景工作時也要放在那裡。
- **macOS 分頁**：系統設定「偏好使用標籤頁：永遠」會把檢視器併入主視窗，`main.rs` 已停用自動併分頁。
- 底部列寬度不足時，核取方塊會換行，不再蓋住「壓縮」按鈕。
- 以上修正在 Linux 的結果見上一節；Windows 已通過編譯與自動化測試，尚未實機操作驗證。
- **複測通過（除錯版，隔離設定）**：
  - 檢視器關閉修正（`28601c8`）：主視窗最小化時，以 Esc、紅色關閉鈕與 Close 按鈕各關閉一次，都沒有留下空白視窗。
  - 剪貼簿按鍵：檔案面板的 Cmd+C／X／V、命令列文字框與 Lister 搜尋框的剪下、複製、貼上，以及與 Finder 雙向複製貼上。
  - `unrar` 6.00 beta 2 的 `-idq`（命令列）：正常內容不混入訊息；密碼錯誤與找不到檔案時，stderr 仍有原因。

### Linux 檔案剪貼簿（2026-12-24，`feat/linux-file-clipboard`）

- **與其他檔案管理員互通**（`src/core/clipboard_linux.rs`）：同時提供 `x-special/gnome-copied-files`、`text/uri-list` + `application/x-kde-cutselection` 與純文字路徑，可分辨複製與剪下。
- Wayland 用 data-control 協定（`wl-clipboard-rs`）；compositor 不支援（例如 GNOME）或 X11 時改用 X11 `CLIPBOARD`。讀取最多等 2 秒；清空時只清自己提供的內容。
- **修正 Ctrl+C／X／V 在檔案面板無效（所有平台）**：eframe 預設把這些按鍵轉成 `Cut`／`Copy`／`Paste` 事件，快速鍵處理收不到；`egui_kittest` 直接送按鍵，所以測試沒發現。現在 `main.rs` 設 `clipboard_shortcuts: false`，由 `src/clipboard_keys.rs` 依焦點分配。macOS 已於 2026-12-25 實機驗證；**Windows 尚未實機驗證**（檔案面板、文字框與 Lister 搜尋框的剪貼）。
- 驗證：隔離的 headless sway 中，Wayland 與 X11 的實際讀寫（含 5 萬個檔案、非 UTF-8 檔名）通過；Wayland 另以實際 App 按鍵確認複製、剪下、貼上外部檔案，以及文字框的剪貼。另以 Folio 0.8.7 確認雙向複製、剪下到 Folio 與「在檔案管理員中顯示」，以及 Lister 搜尋框的剪貼。從 Folio 剪下與 X11 視窗的按鍵已於 2026-12-25 驗證。未驗證：GNOME／KDE 桌面、與 Nautilus／Dolphin 實際互貼。
- 限制：結束本程式後剪貼簿內容消失（除非有剪貼簿管理員）。

### Linux 平台層與外部 RAR 修正（2026-12-24，`fix/linux-platform`）

- **開啟終端機**：優先用 `xdg-terminal-exec`（桌面設定的預設終端機），並加入 `foot`、`ghostty`。
- **磁碟清單**：加入 `/run/media/<user>`（Arch、Fedora 的隨身碟位置），略過卸載後殘留的空目錄。未接實體隨身碟測試。
- **子行程回收**：開啟檔案、編輯器、終端機與執行命令統一經 `platform::spawn_detached`，Unix 上由背景執行緒回收，不留殭屍行程。
- **外部 RAR**：
  - 語系不是 UTF-8 時以 `LC_CTYPE=C.UTF-8` 執行 `unrar`；原本中文檔名會變成 `?`、`_` 且不報錯。
  - 遇到加密的 RAR 會提示改用內建模式。RAR4 加密檔只讀開頭時（F3 預覽大檔），原本會把亂碼當成內容顯示。
  - 讀取改用 `-idq`（原為 `-inul`），失敗時才有原因可顯示。macOS 與 Windows（`UnRAR 7.30 x64`：正常讀取無雜訊、加密無密碼與缺檔皆於 stderr 回報原因）均已用真的 `unrar` 複測此參數。
- 以 UnRAR 7.30 實測：RAR4／RAR5、固實、兩種分割檔、中文與空格檔名，外部與內建模式的清單、讀取與解壓結果一致。App 畫面以一個 RAR5 檔確認外部模式的開啟、F3 與解壓；加密檔與分割檔未操作畫面。

### 分頁滑鼠拖放（2026-12-23，`2a5274c`、`7b9166d`、`16487ef`，Windows）

- **行為**：同面板拖曳為重新排序（游標在目標分頁左／右半邊決定插入側，並畫出插入線）；拖到另一面板的分頁列為**移動**，來源只剩一個分頁時改為**複製**；放在分頁列空白處移到最後。放下後切換到該分頁並啟用該面板。只接受左鍵。
- **實作**：`panel.rs` 的 `take_tab` / `insert_tab` / `move_tab`；`app.rs` 的 `TabDragPayload`（egui drag-and-drop payload）與 `Action::MoveTab`。`to_idx` 以移動前的索引計。
- **注意**：`horizontal_wrapped` 回傳的 response 範圍只包到內容，不含右側空白，所以空白處的放下判定另外延伸到面板右緣；egui 的 `drag_started()` 不分按鍵，需用 `drag_started_by`。
- **限制**：設定隱藏單一分頁列時，只有一個分頁的面板沒有可放下的位置。跨面板採移動或複製尚未與原版 Total Commander 對照。
- **測試**：`move_take_and_insert_tabs`、`drag_tab_reorders_and_moves_to_other_panel`；只用 `egui_kittest` 驗證，未以實機手動拖曳確認。
- 另修正 `toolbar_does_not_swallow_window_at_half_width`：路徑列會依磁碟機按鈕數量換行，本機有 4 台以上時失敗，改為在測試中固定 1 台。

### Quick View 獨立視窗指令、Compare / Sync 進階（2026-12-22，macOS）

- **Quick View**：新增 `Command::QuickViewWindow`（`Ctrl+Shift+Y`，macOS 另有 `Cmd+Shift+Y`）直接開啟獨立視窗；獨立視窗開啟時 `Ctrl+Y` 改為關閉它。原本的 `Ctrl+Q`／`Ctrl+Shift+Q` 會被 egui 預設的 `Options::quit_shortcuts` 攔截而結束程式，已改用 Y；`Ctrl+Q` 在 Linux／Windows 保留為結束程式。
- **Compare by content**：對話框新增 `Ignore whitespace`；以 `CompareSource`（磁碟檔案／封存項目）支援封存檔內比對，封存項目整個載入記憶體，單檔上限 64 MiB。
- **Synchronize directories**：列出單側空資料夾（`SyncItem::is_dir`），掃描後若又有內容則拒絕刪除；新增 `Delete to Recycle Bin / Trash`，預設沿用 `delete_to_trash`，移動失敗不會退回永久刪除。
- **Compare file lists 含子資料夾**：`Command::CompareListsRecursive`（`Alt+Shift+F2`）在背景遞迴掃描（可暫停／取消），標記有差異的整個資料夾；無法讀取的子資料夾視為不同並在狀態列提示。指令總數 68。
- **差異清單**：`Command::ListDifferences`（`Alt+Shift+C`）做與 `Shift+F2` 相同的比較與標記，另開 `dialogs/differences.rs` 列出差異與原因；可依原因篩選、含子資料夾（背景掃描），選取一列時兩側面板游標跟著移動。不執行檔案操作。
- **`wincmd.ini` 目錄熱清單匯入（`src/core/wincmd.rs`）**：熱清單「管理」中輸入路徑匯入；支援子選單（以 `群組 / 名稱` 攤平）、對面路徑、環境變數、`RedirectSection` 與 ANSI／UTF-8 混用，略過非 `cd` 指令與虛擬資料夾，重複項目不重複加入。
- 測試以 `execute_sync_with` 注入假回收動作；UI 測試需關閉 `use_trash`，避免動到使用者真正的垃圾桶。

### 系統 menubar：原生選單列 / 視窗內選單列 / 系統匣 / Linux 全域選單

- **共用選單樹（`src/menu.rs`）**：六個頂層選單（檔案 / 編輯 / 檢視 / 選取 / 工具 / 選項）
  涵蓋全部 65 個 `Command`，每個指令只出現一次（`every_command_appears_exactly_once` 驗證）。
  選單與工具列、快速鍵共用同一個 `App::run_command` 入口（經 `App::run_menu_entry`）與 i18n 文案。
  另有 `TRAY_MENU` 系統匣精簡選單；測試也檢查分隔線不在頭尾、不連續。
- **視窗內選單列（`src/menubar.rs`）**：egui `MenuBar`，Linux / Windows 顯示、macOS 隱藏；
  需要選取的指令在沒有選取時停用，目前的檢視模式以**選取樣式**表示。
  - 快捷鍵用 `Button::shortcut_text` 在同一列右側繪製；不要另外用 `with_layout` 放，
    否則在垂直選單中會獨佔一列，項目高度變兩倍（有測試 `menu_items_stack_without_extra_rows_for_shortcuts`）。
  - 不要手畫 `✓` 等字元：內建字型沒有該字形，缺字時 egui 會 panic。
  - 套用 `shortcut_text` 後無障礙 label 變成 `名稱 快捷鍵`（例如 `Open folder Ctrl+Down`），
    測試用 `item_label(cmd)` 組出完整 label 再查詢。
- **macOS 原生選單列（`src/menu_macos.rs`）**：`muda` 建立 `NSMenu` 並 `init_for_nsapp()`
  （Apple 應用程式選單 + 六個頂層選單 + ⌘, 設定 + ⌘Q 結束）；只有 App 層級項目綁 ⌘ 等價鍵，
  其餘快捷鍵仍由 egui 處理，避免 AppKit 吃掉按鍵。已在 macOS 實測顯示、切換檢視模式與打勾。
- **系統匣圖示（`src/tray.rs`）**：Windows 用 Win32 `Shell_NotifyIconW`（右鍵開選單、左鍵／雙擊顯示視窗），macOS 用 `NSStatusItem`（只顯示圖示，左鍵開選單），Linux 用 KSNI（不需要 GTK）；
  ID 固定為 `rscommander`（桌面環境靠 ID 記住釘選狀態）。
- **Linux 全域選單（`src/menu_dbus.rs`）**：session bus 上以 `org.rscommander.RSCommander` 匯出
  - `com.canonical.dbusmenu`（`/MenuBar`）：`GetLayout` 回傳 `(u(ia{sv}av))` 含遞迴子節點，
    `GetGroupProperties` 參數為 `ai`，`children-display` 為 `submenu`；
  - `org.gtk.Menus`（`/org/rscommander/MenuBar`）：標準 GMenuModel，選單 `(0,0)` 為根、
    `:submenu` / `:section` 皆為 `(uu)`，分隔線以區段表示；
  - `org.gtk.Actions`（`/org/rscommander`）：`List` / `Describe` / `DescribeAll` / `Activate`，
    沒有它選單項目點了不會有動作。
  - 事件經 `EventSink` 送回主迴圈，並同時 `request_repaint()`；少了這一步，畫面閒置時
    D-Bus 點擊要等下一次輸入才會被處理。
- **全域選單註冊（`src/menu_x11.rs`）**：X11 視窗（含 XWayland）從 eframe 視窗控制代碼取得視窗 ID 後，
  寫入 `_KDE_NET_WM_APPMENU_*` 與 `_GTK_*` 視窗屬性，並在選單所在的**同一條** D-Bus 連線上呼叫
  `com.canonical.AppMenu.Registrar.RegisterWindow`（registrar 以訊息發送者認 bus 名稱，不能換連線，
  所以經 channel 交給 D-Bus 執行緒送出）。Wayland 視窗改走 `src/menu_wayland.rs`（見下一項）；
  沒有 registrar 的桌面呼叫失敗屬正常。新增直接依賴 `raw-window-handle`、`x11rb`（原本由 winit 間接引入）。
- **KDE Wayland 註冊（`src/menu_wayland.rs`）**：沿用 winit 的 `wl_display` / `wl_surface`，另開事件佇列，
  以 `org_kde_kwin_appmenu` 的 `set_address` 把「D-Bus 唯一名稱 + `/MenuBar`」掛到主視窗。
  唯一名稱由 D-Bus 執行緒寫入 `DbusMenuHandle::bus_name` 後喚醒 UI。沒有此協定的 compositor 直接略過。
- **設定項**：`Config::show_menubar`（視窗內選單列）與 `Config::show_tray_icon`（系統匣圖示），
  兩者預設開啟，可在「設定 → 一般 → 介面配置」切換；macOS 不顯示選單列開關。
- **驗證狀況（誠實版）**：
  - Omarchy / Hyprland 上確認過：視窗內選單列出現、系統匣圖示註冊到 StatusNotifierWatcher、
    GLib 的 `GDBusMenuModel` / `GDBusActionGroup` 能解析選單（6 個頂層選單、各區段與項目數正確）並列出 65 個動作。
  - 早期記載的「gdbus 呼叫 `GetLayout` 正確回應」**不代表協定正確**：當時簽章缺子節點陣列，
    真正的桌面環境讀不了；已修正並以簽章單元測試保護。
  - **只有單元測試、沒有實機驗證**：`EventSink` 喚醒重繪、X11 視窗屬性與 Registrar 註冊。
  - **完全沒驗證**：GNOME / KDE 上全域選單實際出現（Omarchy 沒有全域選單列）。
  - KDE Wayland：在虛擬 KWin 6.6.7（`kwin_wayland --virtual`）以 `WAYLAND_DEBUG=1` 確認送出
    `create` / `set_address` 且無協定錯誤；**面板的 Global Menu 實際顯示與點擊尚未驗證**。
- **已知限制**：Wayland 上只有 KDE 有全域選單。

### 半寬視窗工具列版面修正（`6057beb`）

- 症狀：視窗只有半寬時工具列被圖示撐滿整個視窗。原因是換行 layout 的交叉軸用 `Align::Center`，
  又在裡面放巢狀 `right_to_left` layout；兩者都會吃掉整塊可用高度。
- 修正：`top_summary_ui` 的換行 layout 改 `Align::Min`，「剩餘空間」文字併入同一個換行流程。
- 回歸測試 `toolbar_does_not_swallow_window_at_half_width`（604 寬下檔案列必須在視窗上 40% 內）。
  **規則**：換行 layout 內不要再放會取得剩餘空間的巢狀 layout。

### 檔名大小寫與測試的平台差異

- 檔名是否不分大小寫由 `core::platform::CASE_INSENSITIVE_FS` 決定（Windows / macOS 是，其他 Unix 否），
  `path_key` 與 `compare.rs` 共用。程式依平台處理本身是對的。
- 先前 4 個在 Linux 失敗的測試（`copies_to_new_name_in_same_folder`、
  `compare_file_lists_classifies_missing_newer_and_size_mismatch`、
  `mark_newer_hide_same_hides_identical_until_f2`、`shift_f5_validates_new_name_and_handles_conflict`）
  原因是把「不分大小寫」當成全平台行為；已改為依平台決定檔名與預期，並新增只在區分大小寫系統跑的比較測試。
  **新寫測試時別假設大小寫不同的檔名一定同名。**

### 遠端連線（FTP / FTPS / SFTP，`feat/remote-ftp-sftp`）

- **遠端核心（`src/core/remote.rs`、`Cargo.toml`）**：
  - 引入純 Rust `suppaftp`（`rustls-aws-lc-rs`）+ `webpki-roots` 支援 **FTP** 與 **Explicit FTPS**（預設驗證 CA 憑證，可選接受自簽憑證），並引入 `russh` + `russh-sftp` + 輕量 `tokio` 支援 **SFTP**（帳密登入與 SSH 私鑰／口令登入）。
  - `RemoteSession` 執行緒安全共享會話，供面板非阻塞瀏覽、建資料夾、改名與讀取檔案前綴；FTP 提前截斷預覽後自動重置控制連線杜絕 RFC 959 `ABOR` 錯位，且絕不對非冪等寫入靜默重試。
  - 串流上傳（`upload_controlled`）、串流下載（`download_controlled`，含衝突覆寫／略過）與遞迴刪除（`delete_remote_controlled`）皆開獨立連線並以 64 KiB 區塊回報進度與支援即時暫停／取消；所有遠端檔名區段嚴格驗證防止路徑穿越與 CRLF 注入。
  - 密碼與私鑰口令僅存記憶體（`RemoteCredentials`，自訂 `Debug` 遮蔽為 `<redacted>`），絕不寫入 `rscommander.ini`。
- **設定持久化、虛擬面板、佇列與 UI（`src/core/config.rs`、`src/panel.rs`、`src/transfer_queue.rs`、`src/lister.rs`、`src/app.rs`、`src/icons.rs`、`src/keymap.rs`、`src/settings_ui.rs`、`src/i18n/zh_tw.rs`）**：
  - `rscommander.ini` 持久化 `remote_*` 連線設定（不含密碼）；`Tab` 新增 `RemoteLocation` 虛擬模式與遠端原始項目快取（切排序／篩選／隱藏檔免重新連網）及歷史記憶。
  - `TransferQueue` 新增 `TransferJobKind::{Download, Upload}` 與 `TransferSpec::{RemoteDownload, RemoteUpload}`，遠端 F5 上傳／下載全面支援前景進度視窗、`Pause`/`Resume`、轉背景與 `Queue (F2)` 非阻斷入列。
  - 新增擬物化 `Remote Connections` 連線管理員（`Command::RemoteConnect`：`Ctrl+F` / `Cmd+K`；`Command::RemoteDisconnect`：`Ctrl+Shift+F` / `Cmd+Shift+K`）、3D 擬物化地球連線圖示 `Icon::Remote`、`ToolbarButton::Remote`、遠端路徑列 `Disconnect` 按鈕、遠端 F7 建資料夾、Shift+F6 與慢點兩下改名、F8 遞迴刪除及 F3 遠端檔案前綴 Lister 預覽。
  - 補齊繁體中文譯文與 7 個單元／端對端測試（內建純 std 本機 loopback `MockFtpServer` 供 `--offline` 端對端驗證，總計 215 passed）。

### 背景作業佇列（Background Transfer Manager，自我審查後合併至 `main`）

- **佇列引擎與暫停閘門（`src/transfer_queue.rs`）**：
  - 新增 `PauseGate`（`AtomicBool` + `Mutex` + `Condvar`）掛載於進度回呼，零改動核心檔案作業簽名即可在每個檔案與 64 KiB 區塊邊界即時暫停／恢復與安全喚醒取消。
  - `TransferQueue` 以 FIFO 循序執行複製、移動、封存解壓與封存打包（避免多筆大量 I/O 互搶頻寬）；支援全域暫停／繼續、待執行項目上移／下移／移除、取消目前作業、保留最近 50 筆完成歷史紀錄與失敗／取消一鍵重試；`adopt_transfer` 零重啟接手前景執行中作業並繼承已累計暫停計時。
- **UI、對話框、工具列與關閉防護（`src/app.rs`、`src/icons.rs`、`src/keymap.rs`、`src/core/config.rs`、`src/settings_ui.rs`、`src/i18n/zh_tw.rs`）**：
  - Copy / Move / Extract / Pack 對話框新增 `Queue (F2)` 按鈕與純 `F2` 快捷入列（排除修飾鍵誤觸，衝突確認時保留背景排隊選項），入列後不阻斷主視窗操作。
  - 前景進度視窗新增 `Pause`/`Resume` 與 `Background` 一鍵移交按鈕；統一五種前景傳輸作業共用 `spawn_transfer_worker`。
  - 新增非模態浮動 `Background Transfer Manager` 視窗（擬物化漸層標題條、長路徑截斷確保右側操作鈕常駐可見、取消中狀態停用重複點擊），以及頂部工具列 `Icon::Queue` 按鈕（`ToolbarButton::Queue`、`Command::TransferManager`：`Ctrl+Shift+B` / `Cmd+Shift+B`）與底部狀態列動態佇列徽章（隱藏視窗時仍定時刷新）。
  - 關閉視窗確認與 `Drop` 同步納管前景與背景佇列作業（`Drop` 同時發取消訊號並共用單一 5 秒等待上限）。
  - 補齊繁體中文譯文與 8 個單元／端對端測試（總計 208 passed）。

### 0.13.0 四大主題實作（全數自我審查後合併至 `main`）

- **多格式封存（`src/core/archive.rs`、`src/core/archive_ext.rs`、`src/settings_ui.rs`、`src/app.rs`、`src/lister.rs`）**：
  - 純 Rust 支援 **7z**（`sevenz-rust2`，含 LZMA2/COPY 與選填 AES-256 密碼加密）、**tar.zst** / **zst**（`zstd` + `tar`）之瀏覽、單檔讀取、解壓與壓縮，維持 zip-slip / symlink / 取消防護與原子寫入。
  - 遵循 Total Commander 策略實作 **RAR**：壓縮與加密（`-hp`）透過外部 `rar` 執行，瀏覽與解壓可選內建 `unrar-rs` 或外部 `unrar`/`rar`；外部行程均設 `stdin(null)`、隔離暫存解壓並驗證結束碼。
  - `Pack Archive` 對話框支援格式下拉切換（自動替換副檔名）與選填密碼；`Settings > Archives` 新增預設打包格式、外部 `rar`/`unrar` 路徑與即時偵測摘要。
- **目錄熱清單（`src/core/config.rs`、`src/keymap.rs`、`src/icons.rs`、`src/app.rs`）**：
  - 新增 `HotlistItem`（支援單一路徑與選填對面面板路徑）並持久化至 `rscommander.ini`；新增 `Command::DirectoryHotlist`（TC `Ctrl+D`，macOS `Cmd+B` + `Ctrl+D`）、3D 金色星星 `Icon::Bookmark` 工具列按鈕與路徑列 `*` 快速鈕。
  - 熱清單對話框支援即時篩選、鍵盤上下／Enter 跳轉、單／雙面板一鍵加入、管理模式編輯／上下排序／移除，並快取遺失路徑狀態避免每幀 stat。
- **自訂欄位與檢視模式（`src/core/config.rs`、`src/settings_ui.rs`、`src/context_menu.rs`、`src/app.rs`）**：
  - 新增 `ViewMode`（`Full` / `Brief` / `Thumbnails`）供左右面板獨立切換與持久化（路徑列 `F`/`B`/`T` 鈕、空白右鍵選單與 `Ctrl+F1`/`Ctrl+F2`/`Ctrl+Shift+F1` 快速鍵）；`Thumbnails` 採虛擬化卡片網格與懶啟動單一背景執行緒非同步縮圖快取（96×96 LRU 上限 128 張）。
  - 新增 `ColumnKind` 自訂欄位順序與各欄寬度（`Settings > Display` 勾選顯示、px 寬度與左右調序，搭配表頭拖曳調整寬度）。
- **設定畫面擴充與擬物化收尾（`src/core/fonts.rs`、`src/core/config.rs`、`src/settings_ui.rs`、`src/skin.rs`、`src/app.rs`）**：
  - `fonts.rs` 新增 `find_style_variant` 支援斜體／粗斜體字型匹配；`Settings > General` 新增工具列按鈕顯示自訂；`Settings > Display` 新增左右面板檢視模式與分割比例（20%–80%，即時預覽）；`skin::dialog_header_strip` 提供 iOS 5 金屬漸層對話框標題條，並修正 `Settings` 視窗 `ScrollArea` 缺 `min_scrolled_height` 造成的垂直震盪。

### Quick View 獨立視窗與 F3 獨立 Lister 視窗（已合併至 `main`）

- **核心（`src/viewer.rs`、`src/lister.rs`）**：
  - `viewer.rs` 新增 `load_file_prefix`（`meta.is_file()` 防 FIFO／裝置檔阻塞與 `EINTR` 重試）、`decode_text_bytes`、`is_binary_bytes`、`line_ranges`（O(N) 一次建立行索引供 O(1) 隨機存取）與 Unicode 安全的 `find_matching_lines`（避免大小寫轉換變長切字 panic）。
  - 新增 `src/lister.rs`（零新增相依）：以 `egui::Context::show_viewport_immediate` 在原生環境開啟獨立作業系統視窗（最多 16 個，同檔案重按 F3 聚焦重載），在 `egui_kittest` 自動退回內嵌視窗；支援 `Preview`（圖片／Markdown＋Mermaid，深淺色自動同步）／`Text`（自動換行、即時搜尋 `Find`/`Aa`/`Prev`/`Next` 與高亮捲動）／`Hex`（前 64 KiB）即時切換、`Reload` 與「跟隨游標（Follow cursor）」鎖定切換；原生視窗支援 `Esc`/`Cmd+W`/`Ctrl+F`/`F3`/`Shift+F3`/`1`/`2`/`3`/`W`/`F5`/`Ctrl+R`。
  - 統一圖片安全載入（`read_image_file_bytes`、`load_image_texture`）：檢查 `meta.is_file()`、以 `MAX_IMAGE_BYTES + 1` 偵測超限、超過 GPU `max_texture_side` 時等比縮圖上傳避免 debug_assert panic，並同時修補內嵌 Quick View 的相同風險。
- **整合（`src/app.rs`、`src/i18n/zh_tw.rs`）**：
  - `F3`、ZIP 封存檢視與 Find Files `View` 全面改開非阻斷式獨立 Lister 視窗（移除舊阻斷式 `Modal::Viewer`），Find Files 開啟檢視時保留搜尋結果視窗；內嵌 Quick View 頂部新增 `Pop out` 按鈕一鍵彈出為獨立跟隨視窗。
  - 補齊繁體中文譯文與 7 個單元／端對端測試（總計 184 passed）。

### 慢點兩下就地編輯檔名（`4db34d9`，已合併至 `main`）

- **設定與介面（`src/core/config.rs`、`src/settings_ui.rs`）**：新增 `slow_click_rename: bool`（預設 `true`，持久化至 `rscommander.ini`），於「設定 → 操作 → 滑鼠與選取」提供開關，啟用「單擊開啟」時自動停用避免衝突，並支援還原預設值。
- **觸發與編輯流程（`src/app.rs`）**：僅於作用中面板已選中列的「檔名欄位」無修飾鍵再次左鍵單擊時預約（`SLOW_CLICK_RENAME_DELAY = 400 ms`），確認非雙擊開啟後進入就地編輯；封存檔內、搜尋結果視圖與 `..` 不觸發。進入時檔案預選主檔名（不含副檔名），資料夾／無副檔名檔案／`.gitignore` 類隱藏檔全選；`Enter` 提交改名（呼叫 `ops::rename_in_place`，失敗顯示錯誤並保留編輯框）、`Esc` 取消、失焦自動提交；`Shift+F6` 維持既有改名對話框。
- **測試與譯文**：補齊繁體中文譯文與 `inline_rename_selects_stem_for_files_and_full_name_for_dirs`、`slow_click_inline_rename_renames_file_and_respects_setting` 等測試（總計 176 passed）。

### 檔案分割與合併（`02e30e0`，已合併至 `main`）

- **核心（`src/core/split.rs`）**：零新增相依，複用 `flate2::Crc` 計算 IEEE CRC-32；支援 Total Commander `.001`/`.002`… + `.crc` 格式（解析含 UTF-8 BOM 與路徑穿越防護）、常用預設大小 / 自訂大小（`B/KB/MB/GB`）/ 依份數平均分割，64 KiB 串流與取消清理殘檔。
- **UI、快速鍵與右鍵選單（`src/app.rs`、`src/icons.rs`、`src/keymap.rs`、`src/context_menu.rs`）**：新增 `Icon::Split` / `Icon::Combine`、`Command::SplitFile` / `Command::CombineFiles`、工具列智慧按鈕（在 `.001`/`.crc` 上自動開啟合併，否則分割）、合併 CRC-32 不符警告對話框與 2 個 `egui_kittest` 端對端測試。

### SHA-256 / MD5 校驗檔建立與驗證（`7bd1dfb`，已合併至 `main`）

- **核心（`src/core/checksum.rs`）**：支援 SHA-256 / MD5 雜湊計算、單一或每檔獨立校驗檔建立，以及相容 GNU / BSD 格式的批次驗證與取消／進度回報。
- **UI、快速鍵與右鍵選單**：新增 `Icon::Checksum`、工具列智慧按鈕（在 `.sha256`/`.md5` 上自動驗證，否則建立）、驗證結果總覽對話框與端對端測試。

### 回收筒 / 垃圾桶細部進度與取消（0.12.0，已合併至 `main`）

- **核心（`src/core/ops.rs`、`src/core/platform.rs`）**：以 `recycle_items_controlled(paths, cancel, progress)` 取代原本一次批次的 `recycle_items`。開啟一次 `platform::TrashBin`（Unix 不重複初始化垃圾桶目錄；XDG `.trashinfo` 保留 symlink 原始路徑且 `rename` 失敗時清理孤兒檔），直接以頂層項目計數不遞迴掃描子樹；Windows 以 32 項為一批呼叫 `SHFileOperationW`、Unix 逐項搬移。每批前檢查取消並回報項目名稱；取消回傳 `OpError::Cancelled(report)`，中途 I/O 錯誤亦附帶已移走數量。
- 批次邏輯在私有 `recycle_each`，接受注入的回收函式；測試 `recycle_reports_progress_and_stops_on_cancel` 與 `unix_trash_bin_handles_broken_symlink_and_cleans_orphan_trashinfo` 皆不碰真正的垃圾桶。
- **UI（`src/app.rs` `spawn_delete_job`、`poll_job`、`job_ui`）**：移除了 UI 主執行緒的同步 `scan_paths`（避免大資料夾卡住 UI 與重複掃描）；50 ms 節流 callback 在離開 `Preparing...` 切換到首項時立即放行；無 bytes 總量時隱藏空 bytes 進度條；取消狀態列顯示已移走／已刪除數量。
- 移除不再使用的譯文 `{} item(s) to the Recycle Bin`，補齊取消／錯誤附帶已移走數量的繁中譯文。
- 限制：取消粒度為頂層項目／批次（單一大型資料夾移動中無法中斷）；單一項目內的進度需改用 `IFileOperation`。

### Find Files 進階篩選條件（大小 / 日期 / 屬性）

- **搜尋核心（`src/core/search.rs`、`src/core/listing.rs`）**：
  - 將 `listing.rs` 跨平台屬性位元計算抽成共用 `entry_attributes`，供目錄列表與搜尋共用。
  - 新增 `SizeUnit`（B / KB / MB / GB）、`AgeUnit`（分鐘 / 小時 / 天 / 週 / 月 / 年）、`AttrState`（三態 `Any` / `Required` / `Excluded`）、`AttrFilter`（Directory / Hidden / Read-only / Archive / System）、`parse_date_ymd`（含閏年檢查）與 `parse_date_range`。
  - `SearchQuery` 擴充 `min_size`、`max_size`、`modified_after`、`modified_before`、`attributes`；設定大小篩選時自動排除資料夾結果（仍可遞迴子資料夾）。
- **Finder UI（`src/app.rs`、`src/i18n/zh_tw.rs`）**：
  - `FinderDialog` 新增 `General` / `Advanced` 分頁與 `Clear advanced` 一鍵重設；`Advanced` 提供修改日期區間（`YYYY-MM-DD`）、不早於（相對時間）、檔案大小上下限與單位、五項三態屬性切換按鈕（銀 / 藍 / 紅）。
  - `build_finder_query` 於啟動搜尋前驗證所有進階輸入，格式或區間錯誤時直接回報並阻擋搜尋；補齊所有繁體中文翻譯。
- **測試隔離修正（`src/app.rs`）**：`App::new_with_config` 有傳入 `config_path_override` 時改用 `Config::load(&path)`，不再 fallback 讀取本機真實 `user_path()`（避免本機 `language=zh-TW` 干擾英文 UI 測試）。
- 測試：新增 4 個測試（`filters_by_size_range_and_excludes_directories`、`filters_by_modified_date_and_parses_date_strings`、`filters_by_attributes`、`find_files_advanced_filters_by_size_and_attributes`），總計 112 passed。

### 移除左上角標題與新增高解析去背圖示主題／App Icon 切換

- **移除工具列左上角 `RSCommander` 標題與分隔線**：`src/app.rs` `top_summary_ui` 釋放工具列左側版面。
- **內嵌高解析去背圖示資產（`assets/icons/`）**：透過 `include_bytes!` 將 3 套工具列與資料夾圖示（128×128 RGBA PNG，共 36 張）與 4 款 macOS squircle App Icon（512×512 RGBA PNG，共 4 張）直接編譯進執行檔，零外部路徑依賴。
- **設定持久化（`src/core/config.rs`）**：新增 `IconTheme`（預設 `CraftedSkeuo` 風格 C，可切換 `MacOs3D` 風格 A、`ModernDuotone` 風格 B、`Classic` 內建 SDF）與 `AppIconStyle`（預設 `RustCopper` Option 2，可切換 `DualPane` Option 1、`ClassicCompass` Option 3、`LiquidGlass` Option 4），以 `icon_theme=` 與 `app_icon=` 寫入 `rscommander.ini`。
- **即時預覽與還原（`src/app.rs`、`src/icons.rs`、`src/i18n/zh_tw.rs`）**：
  - 「設定 → 外觀」新增「工具列圖示風格」下拉選單與 4 款「應用程式圖示」縮圖選擇器（選取時藍框高亮），切換即時套用（含 `ViewportCommand::Icon` 更新執行中視窗／Dock 圖示），按 Cancel / Esc 還原。
  - 調整設定對話框卡片捲動區 `max_height`（`height - 220.0`），避免小視窗下底部 OK / Cancel 按鈕被推至邊緣。
- **啟動與 `.app` 打包預設圖示（`src/main.rs`、`examples/make_iconset.rs`）**：`main.rs` 啟動前即依 `rscommander.ini` 套用偏好 App Icon；`make_iconset.rs` 預設輸出 `RustCopper`（Option 2），亦支援第二個參數指定款式。
- 測試：新增 `icons::tests::embedded_icon_themes_and_app_icons_decode_cleanly`，擴充 `config::tests::round_trips_settings` 與 `app::tests::settings_dialog_applies_colors_and_saves_them`，總計 108 passed。

### 關閉確認、捲動記憶、Feed to listbox、擬物化收尾與 macOS `.app` 打包（`30e5593`）

- **背景工作進行中關閉視窗確認**：`src/app.rs` 攔截 `viewport().close_requested()`，有背景工作時送出 `ViewportCommand::CancelClose` 並跳出置中確認視窗（`Continue running` / `Cancel job and exit`）；確認取消後設 `cancel` 旗標並關閉視窗。
- **精確捲動位置記憶**：`src/panel.rs` 的 `DirMemory` 與 `Tab` 記錄 `scroll_offset_y` / `pending_scroll_offset_y`，離開目錄、切換分頁或對調面板時精確還原垂直捲動位置；`src/app.rs` 改由 `TableBuilder::vertical_scroll_offset` 套用並透過 `scroll_out.state.clamped_offset().y` 回寫。
- **Find Files → Feed to listbox**：`src/panel.rs` 新增 `SearchFeed` 虛擬清單模式（`set_search_feed` / `clear_search_feed`），`Find Files` 新增 `Feed to listbox` 按鈕直接把搜尋結果送進面板，支援排序、篩選、檢視、複製 / 移動 / 刪除 / 改名 / 壓縮；刪除後刷新仍保留剩餘結果，按 `F2` 或 `Backspace` 返回搜尋根目錄。
- **擬物化外觀收尾**：`src/skin.rs` 新增 `apply_chrome_style`、`apply_chrome_visuals`（統一視窗外框、陰影、捲軸、ComboBox、DragValue 與彈出選單樣式）、`small_button`（分頁列 `x` / `+`）與 `selectable_row`（Find Files 結果列）。
- **macOS `.app` 打包與設定檔路徑切換**：
  - `src/core/config.rs` 新增 `is_inside_macos_app_bundle` 與 `Config::default_path_for_exe`：從 `.app/Contents/MacOS/` 啟動時自動改用 `Config::user_path()`（`~/Library/Application Support/RSCommander/rscommander.ini`）。
  - 新增 `examples/make_iconset.rs`（以 `icons::app_icon_rgba` 輸出 10 種尺寸 PNG）與 `scripts/package_macos.sh`（一鍵建置 release、`iconutil` 產出 `.icns`、組裝 `target/macos/RSCommander.app` 與 ad-hoc 簽章）。
- 測試：新增 5 個測試（`remembers_scroll_offset_per_directory_and_tab`、`closing_window_during_background_job_prompts_confirmation`、`finder_feed_to_listbox_populates_panel_and_exits_on_refresh`、`small_button_and_selectable_row_respond_to_clicks`、`detects_macos_app_bundle_and_uses_user_path`），總計 107 passed。

### macOS 預設 Cmd 快速鍵（`a9a323c`）

- `src/keymap.rs`：`Keymap::default()` 在 `cfg!(target_os = "macos")` 下補齊常用 Cmd 對應（附於主要按鍵之後，保留原本工具列提示與 F 鍵習慣，避開系統保留的 `Cmd+Q` / `Cmd+H` / `Cmd+M`）：
  - 導覽：`Cmd+Left` / `Cmd+Right`（上/下一頁）、`Cmd+Up`（上層）、`Cmd+Down`（開啟）、`Cmd+T` / `Cmd+Shift+T` / `Cmd+W`（分頁）。
  - 選取與檢視：`Cmd+A`（全選）、`Cmd+R`（重新整理）。
  - 檔案作業與工具：`Cmd+C` / `Cmd+X` / `Cmd+V`（複製 / 剪下 / 貼上）、`Cmd+Backspace`（移至垃圾桶）、`Cmd+Shift+Backspace`（永久刪除）、`Cmd+Shift+N`（新增資料夾）、`Cmd+I`（屬性）、`Cmd+F`（尋找檔案）。
- 測試：新增 `keymap::tests::macos_default_cmd_shortcuts`，更新 `overrides_round_trip_and_steal_keys` 與 `settings_dialog_rebinds_shortcut_and_saves_it`（102 passed）。

### 設定畫面 Shortcuts 分頁與點擊檔名修正（`9bc6c5b`）

- 檔案列表關閉 `style.interaction.selectable_labels`，點擊檔名即可直接選取該列。
- 設定畫面新增 `Shortcuts` 分頁：可新增 / 移除 / 還原各指令快速鍵，搶用已指派按鍵時從原指令移除並提示；無修飾鍵的一般鍵保留給導覽與快速搜尋。
- `rscommander.ini` 只存與預設不同的快速鍵：`shortcut.<指令>=<按鍵…>`。

### Quick View Markdown 預覽與 Mermaid 圖表（`921becf`）

- 新增 `src/mdview.rs`：以 `egui_commonmark` 繪製 Markdown，```` ```mermaid ```` 區塊經 `fermaid` 轉 SVG、`resvg` 點陣化顯示；配色隨深淺色外觀切換。
- 預覽內文 15 pt、加大間距與內距；vendor `vendor/egui_commonmark_backend/` 並修補行高為字高 1.5 倍（見 `PATCHES.md`）。
- `refresh_quick_view` 改為先比對 `quick_view_identity`（含 `dark_mode`）再重建預覽，避免每畫格重讀檔案與重繪圖表。

### macOS 風格設定畫面、深淺色外觀與快速鍵對照表（`960b910`）

- **設定畫面改版**：macOS「系統設定」版面（左側分類欄、標題卡、圓角分組卡片）；卡片區可捲動，大字型時 OK / Cancel 仍可見；支援 `Cmd+,`（非 macOS 為 `Ctrl+,`）與 `Alt+O` 開啟。
- **深淺色外觀**：新增「外觀」頁（自動 / 淺色 / 深色，自動模式跟隨系統即時切換）；淺色與深色各存一組配色（`theme=`、`dark_*`）；`src/skin.rs` 擬物化元件加入深色樣式。
- **快速鍵對照表**：新增 `src/keymap.rs`（`Command` 列舉與 `Keymap` 對照表）；`handle_key`、工具列提示、功能鍵列與 F1 說明統一查表產生；`=` / `+` 一律視為 `Plus` 並忽略 Shift。

### 繁體中文 i18n 與 Rust 2024（`2cfcc8d`、`99fd907`）

- 新增 `src/i18n/`（`tr!` 巨集、英文原文為 key、`src/i18n/zh_tw.rs` 內建繁中譯表，含 F1 說明）；`language=` 寫入 `rscommander.ini`，設定畫面 Display 分頁可即時切換預覽；測試強制檢查所有 `tr!` key 皆有譯文。
- `Cargo.toml` 升級至 Rust `edition = "2024"`。

### MVP 0.11（擬物化對話框）

- `src/skin.rs` 新增：`button` / `button_tone` / `enabled_button`（`bar_button` 改共用內部 `glossy_button`）、`checkbox`、`field` / `field_sized`（`inset_overlay` 內凹陰影）、`status_bar`。見 architecture 5N。
- `src/app.rs`：全部 `ui.button`、`add_enabled(.., Button::new)`、`ui.checkbox`、TextEdit（含路徑列、命令列）與狀態列改用 skin 元件；主要動作藍色、Delete 紅色。清單內無框按鈕、ComboBox、DragValue、分頁切換標籤維持 egui 預設。
- 測試：新增 `skin::tests::checkbox_toggles_and_reports_state`；`shift_f5_validates_new_name_and_handles_conflict` 因按鈕變高、視窗多幀才穩定，點 `Overwrite all` 前多跑 4 幀。
- 驗證：`cargo fmt --check`、`cargo test --offline` 80 passed、`cargo build --release --offline` 成功；以臨時 `.app` 實機截圖確認 Settings 對話框（藍色 OK、銀色按鈕、內凹文字框、核取方塊勾選變藍）、功能鍵列核取方塊與狀態列。


### MVP 0.10（macOS）

- **macOS 測試修正**：原本 10 個測試失敗。原因：macOS 暫存目錄 `/var` 是 `/private/var` 的 symlink（測試 helper `temp_root` / panel `temp_dir` 改為回傳 canonicalize 後路徑）、`resolves_relative_and_quoted_paths` 用 Windows 路徑（拆成 `cfg(windows)` / `cfg(not(windows))` 兩版）、字型目錄只掃 Windows、設定畫面測試換字型後版面下一幀才穩定導致點到 Cancel（點 OK 前多跑 4 幀）。
- **Unix / macOS 平台層**（`core/platform.rs::unix_impl`，見 architecture 5L）：日期、剩餘空間、磁碟區、`open`、`~/.Trash`、NSPasteboard 檔案剪貼簿（osascript JXA）、`edit_file`（F4 / Shift+F4，取代寫死的 `notepad.exe`）、`path_key` 依平台處理分隔字元與大小寫；`listing.rs` Unix 隱藏 / 唯讀 / symlink 屬性；`config.rs::user_path`、`fonts.rs::font_directories` 加 macOS / Linux 路徑；`cd` 無參數用 `HOME`。新增相依 `libc`（僅 unix）。
- **Mark newer, hide same**（Ctrl+Shift+F2 / `Hide Same` 按鈕，見 architecture 5J）：`FileListComparison.same_names`、`Tab.comparison`、`start_compare_lists(hide_same)`、`clear_comparison_view`、面板 `Comparison:` 標籤。
- **3D 擬物化圖示**（見 architecture 5K）：新模組 `src/icons.rs`；檔案列表列高 24 / 圖示 20 px；磁碟機按鈕加圖示；`main.rs` 設定 App 圖示。
- **擬物化工具列**（見 architecture 5M）：新模組 `src/skin.rs`；上方大圖示工具列、下方光澤功能鍵（F8 紅、Run 綠）、面板分頁 / 導覽 / 磁碟按鈕、金屬欄位標題、玻璃藍游標列；`icons.rs` 新增 26 個工具列圖示與 `Canvas::transformed`。測試新增 `skin::tests` 2 個。
- 測試新增 7 個：`listing::unix_dotfiles_are_hidden_and_readonly_is_reported`、`platform::tests` 3 個、`icons::tests` 2 個、UI `mark_newer_hide_same_hides_identical_until_f2`；compare 核心測試補 `same_names` 斷言。


### Compare by content 多選取完整語意（MVP 0.9）

- `src/core/compare.rs` 新增選取配對純函式與型別（不依賴 UI / 面板型別）：
  - `CompareFile { name, path }`、`CursorTarget::{Empty, NotAFile, File(CompareFile)}`、`CompareSide { selected, cursor, files }`（`selected` / `files` 依面板顯示順序且只含一般檔案）。
  - `ComparePickError::{NoFileUnderCursor, CursorNotFile, NoMatchingFile(String)}` + `Display`（字串沿用既有狀態列訊息，例如 `No matching file '...' in the other panel. Select one file in each panel to compare different names.`）。
  - `ComparePair { left, right }`；`pick_compare_pair(left, right, active_is_left) -> Result<ComparePair, ComparePickError>`：
    1. 來源側選取 >= 2 → 前兩個選取檔（第一個在左欄、第二個在右欄，不參考另一側）。
    2. 來源側單選 → 另一側第一個選取檔；另一側無選取 → 另一側同名檔（`eq_ignore_ascii_case`）。
    3. 來源側無選取 → 游標檔與另一側同名檔（即使另一側有選取，仍只用同名檔）。
    4. 跨面板配對固定左面板在 `left`、右面板在 `right`（作用中為右側時互換）；同側多選不互換。
- `src/panel.rs` 新增 `Tab::compare_side() -> CompareSide`：由 `entries` 過濾 `is_selectable() && !is_dir_like()`，`selected` / `files` 保持面板顯示順序（「前兩個 / 第一個被選取」是清單順序，不是按鍵先後）；游標依序對應 `CursorTarget::{Empty, NotAFile, File}`。
- `src/app.rs::start_compare`：移除內嵌的 `single_selected` 與同名搜尋流程，改呼叫 `pick_compare_pair`；錯誤透過 `ComparePickError::to_string()` 寫入狀態列；其餘 metadata 檢查、`compare_files`、`CompareDialog` 流程不變。
- `src/app.rs`：狀態列版本字串 `RSCommander 0.9`；F1 說明更新 `Alt+C`（`Compare by content (selected files or cursor vs same name)`）與 `Alt+O`（`Settings (font, bold, colors)`）。
- 測試（新增 6 個，總數 70）：
  - core `compare::tests`：`pick_compare_pair_prefers_first_two_selected_on_active_side`、`pick_compare_pair_single_selection_uses_first_target_selection`、`pick_compare_pair_falls_back_to_same_name_file`、`pick_compare_pair_cursor_fallback_and_errors`。
  - UI：`compare_by_content_multiple_selection_uses_first_two`（左側依顯示順序選三檔、刻意亂序按鍵 → 比較 a.txt / b.txt，diff_count = 1）、`compare_by_content_single_selection_uses_first_target_selection`（左側單選 only.txt、右側多選 first.txt / second.txt 且右側另有同名 only.txt → 比較 only.txt / first.txt 而非同名檔）。
- 版本：`Cargo.toml` / `Cargo.lock` bump `0.9.0`（`Cargo.lock` 另修復先前遺失的 `dependencies = [` 行）。
- 文件：README、`docs/architecture.md`（5D 更新、5H 加 0.8 補充、新增 5I、設定檔格式、測試清單、路線圖）、`docs/features.md`（Configuration / Alt+C / Alt+O / 對話框 / 待辦）、`Handoff.md`。
- 驗證：`cargo fmt --check` 通過；`cargo test --offline` 70 passed / 0 failed；`cargo build --release --offline` 成功；release 煙霧測試 alive=True, title=RSCommander, responding=True，測試後刪除 `target/release/rscommander.ini`。

### 先前並行變更補記：設定畫面粗體與 Colors 分頁（MVP 0.8）

本次開始前工作樹已包含這批改動（64 個測試、Cargo.toml 已寫 0.8.0），但 Handoff / README / docs 與狀態列仍停在 0.7，且 `Cargo.lock` 的 `rscommander` 套件缺少 `dependencies = [` 行（無法編譯）。本次修復 Cargo.lock、一併補記文件，並把版本推進至 0.9.0。

- `src/core/config.rs`：`Config` 新增 `font_bold: bool`、`panel_bg` / `text_color` / `selection_color: String`（`rrggbb` 十六進位，空字串 = 預設色）；parse / serialize 支援（`font_bold` 接受 `1` / `true`）。
- `src/core/fonts.rs`：`FontNames` 同時提供家族與子家族（nameID 2 / 17）；新增 `find_bold_variant(fonts, family)`；測試改名 `reads_family_and_subfamily_from_font_bytes`。
- `src/app.rs`：
  - `SettingsDialog` 改分頁式（`SettingsTab::{Display, Colors}`）；Display 分頁新增 Bold 核取方塊與缺少粗體時的提示 `No bold face installed for <name>; using the regular face.`；Colors 分頁提供 `Panel background` / `Text color` / `Selection color` 三個不透明調色盤。
  - `DisplaySettings { family, size, bold, theme: ThemeSettings }`；`apply_display_settings`、`apply_pending_settings`、`restore_original_settings`、`apply_theme`；`App::theme`、`hex_to_color` / `color_to_hex`；`Outcome::Settings { settings }`。
  - 測試：`settings_dialog_sets_font_family_size_and_bold`（原 `..._and_size` 擴充，驗證 `font_bold=1`）與 `settings_dialog_applies_colors_and_saves_them`（驗證 `panel_bg` / `text_color` / `selection_color` 寫入 ini）；`config::tests::round_trips_settings` 驗證新欄位。

### 較早 session：設定畫面（Alt+O）：字型名稱與字型大小（MVP 0.7）

- 新增 `src/core/fonts.rs`（無外部相依）：
  - `installed_fonts()`：掃描 `%WINDIR%\Fonts` 與 `%LOCALAPPDATA%\Microsoft\Windows\Fonts` 的 `.ttf` / `.otf` / `.ttc`，以家族名稱去重排序。
  - `family_from_font_file(path)` / `family_from_font_bytes(data)`：解析 sfnt（TrueType / OpenType / TrueType Collection）的 `name` 表，取 nameID 1（Font Family）或 nameID 16（Typographic Family），優先 Windows 平台 + 英文（0x0409）；只讀檔頭 / 表格目錄 / `name` 表，不會載入整個字型檔。
  - `find_font_file(fonts, family)`（不分大小寫）、`read_font_file(path)`、`scan_font_directory(dir)`、`font_directories()`。
- `src/core/config.rs`：`Config` 新增 `font_family: String`（空字串 = 內建字型）與 `font_size: f32`（預設 13.0；`MIN_FONT_SIZE` 6.0 / `MAX_FONT_SIZE` 48.0）；解析 `font_family` / `font_size`，序列化寫出。
- `src/app.rs`：
  - `Modal::Settings(SettingsDialog)` 與 `Outcome::Settings { family, size }`；入口為工具列 `Settings (Alt+O)` 按鈕與 `Alt+O` 快捷鍵（`handle_key` 的 alt 分支新增 `Key::O`）。
  - 對話框內容：`Font` 下拉（已安裝字型 + `(built-in)`）、`Font name` 文字欄（手動輸入）、`Size` 數值欄（6–48）與 8/10/12/14/16/18/20/24 快取按鈕、預覽列、`OK` / `Cancel` / `Restore defaults`。
  - 即時預覽：`apply_pending_font` 於家族或大小改變時立刻套用；`SettingsDialog::font_data` 快取字型資料避免重複讀檔；找不到字型檔時顯示 `Font not found: <name>` 且不套用。
  - `Cancel` 還原開啟對話框前的設定；`OK` 經 `App::save_config` 立即寫入 `rscommander.ini`，狀態列顯示已儲存。
  - 字型套用：`apply_font_settings` / `install_user_font` / `install_builtin_font` / `set_text_styles`；使用者字型插到 **Proportional** 家族最前面（後面保留內建字型當後備），等寬字型維持內建家族；大小以 Body / Button / Small / Heading / Monospace = 1 / 0.96 / 0.85 / 1.3 / 0.96 比例套用。
  - 啟動時（`new_with_config`）即依設定檔套用字型；字型已被移除時退回內建字型並在狀態列說明。
  - `App::font_list` 快取已安裝字型清單，避免每次開啟設定畫面都重新掃描字型目錄。
  - F1 說明新增 `Alt+O          Settings (font name and size)`；狀態列版本字串改為 `RSCommander 0.7`。
- 測試（新增 5 個，總數 63）：
  - core `fonts::tests`：`reads_family_name_from_font_bytes`（合成 sfnt）、`ignores_garbage_and_truncated_data`、`scans_directory_and_finds_font_file`。
  - core `config::tests::clamps_font_size_and_defaults_font_family`；既有 round-trip 測試加上字型欄位。
  - UI `settings_dialog_sets_font_family_and_size`：Alt+O 開啟對話框（預設內建字型 / 13 pt、列出已安裝字型）→ 輸入不存在的字型名稱顯示錯誤且對話框不關閉 → 改選有效字型並調整大小 → OK → 設定寫入 `rscommander.ini`。
- 版本：`Cargo.toml` / `Cargo.lock` bump `0.7.0`。
- 文件：README（「設定畫面（Alt+O）」章節、快捷鍵、測試數、已知限制）、`docs/architecture.md`（新增 5H 節、模組圖、設定檔格式、測試清單）、`docs/features.md`（Configuration 類別、鍵盤對照、對話框清單）。
- 實機驗收（已用桌面自動化完成）：開啟設定畫面 → 下拉清單可列出已安裝字型（3 of 9 Barcode / Agency FB / Alef / Algerian / Amiri / Amiri Quran / Arial…）→ 輸入 `Consolas` → 選 18 → 整個 UI 即時換成 Consolas 18 pt → 按 OK → 狀態列顯示 `Settings saved (font: Consolas, size: 18 pt) -> …\rscommander.ini` → 關閉重開後仍是 Consolas 18 pt，設定畫面也顯示 `Font: Consolas` / `Size: 18.0 pt`。

### 較早 session：MVP 0.6（Shift+F5 同目錄複製改名）

- `src/core/ops.rs` 新增三個與既有複製流程平行的 API（`validate_copy` / `collect_conflicts` / `execute_copy_controlled` 簽名與行為不變）：
  - `validate_copy_to(src, dest) -> io::Result<()>`：驗證把單一 `src` 複製成完整目的路徑 `dest`（可改名）。檢查來源存在、目的名稱合法（`validate_item_name`）、目的父資料夾存在、不得與來源相同（`same_path`，不分大小寫）、資料夾不得複製到自己的子樹（`is_same_or_inside`）；相同路徑訊息為 `The new name is identical to the current name.`。
  - `collect_conflicts_to(src, dest) -> Vec<PathBuf>`：重用 `collect_conflict`，列出改名後目的路徑會覆寫的項目（目的為既有資料夾時遞迴列出子項目）。
  - `execute_copy_to_controlled(src, dest, policy, cancel, progress)`：重用 `copy_item`、`ConflictPolicy`、進度回報與取消機制。
- `src/app.rs`：
  - `handle_key` 的 `Key::F5` 分支：`m.alt && !m.ctrl` → pack；`m.ctrl` → sort Date；`m.shift` → `start_copy_in_place()`；其餘 → `start_copy()`。
  - 新增 `start_copy_in_place`：封存面板拒絕（`Copying with rename inside an archive is not supported. Extract first.`）；沒有選取時沿用 `No file or folder selected to copy.`；單選時 `rename_to = Some(default_copy_name(source))`、`dest_dir` 設為來源資料夾（改名模式下不顯示）；多選時 `rename_to = None` 並沿用一般 Copy 對話框（目標欄位是資料夾，預設來源資料夾）。
  - 新增 `default_copy_name(source)`：檔案為 `<stem> - Copy.<ext>`（無副檔名為 `<name> - Copy`），資料夾為 `<name> - Copy`。
  - `TransferDialog` 新增 `rename_to: Option<String>`（Some = 改名模式）；`Outcome::Transfer` 新增 `rename_to: Option<String>`。
  - `render_transfer_dialog`：改名模式視窗標題 `Copy (same folder)`，標籤 `New name:`，下方顯示 `Folder: <來源資料夾>`；任一欄位變更時清除衝突與錯誤；標題列 / 按鈕仍為 `Copy` / `Cancel`；衝突區按鈕 `Apply choices` / `Overwrite all` / `Skip all` 共用同一份流程。
  - `validate_transfer_target` 改回傳 `(PathBuf, Option<String>)`：改名模式以 `validate_item_name` + `validate_copy_to` 驗證並回傳 `(base_dir, Some(trimmed))`；一般模式沿用 `validate_copy` / `validate_move_to_dir`。
  - 衝突清單：改名模式以 `collect_conflicts_to(src, dest_dir.join(name))` 產生；成功後 `Outcome::Transfer { dest_dir: base_dir, rename_to: Some(name), ... }`。
  - `spawn_copy_job` 新增 `rename_to: Option<String>` 參數；當 `(Some(name), [src])` 時呼叫 `execute_copy_to_controlled(src, dest_dir.join(name), ...)`，否則維持 `execute_copy_controlled`。`JobKind::Copy`、進度視窗與 `poll_job` 完成處理、狀態列訊息皆不變。
  - `show_help` 說明新增 `Shift+F5       Copy with a new name in the same folder`；UI 初始狀態列改 `RSCommander 0.6 - ...`。
- 測試（58 個）：
  - core `ops::tests::copies_to_new_name_in_same_folder`：新名稱複製、原檔保留、衝突 Skip / Overwrite、同名與非法字元拒絕、不存在的目標資料夾、資料夾改名、禁止複製進子樹。
  - UI `shift_f5_copies_to_new_name_in_same_folder`：單選 → Shift+F5 → 確認 `rename_to = Some("a - Copy.txt")` → 改成 `renamed.txt` → Copy → 左面板出現新檔、原檔保留、右面板無檔案。
  - UI `shift_f5_validates_new_name_and_handles_conflict`：`A.txt` 同名錯誤、`bad:name.txt` 非法字元錯誤、`existing.txt` 已存在顯示衝突清單 → Overwrite all 覆寫。
  - UI `shift_f5_multiple_selection_uses_folder_mode`：多選 → Shift+F5 → `rename_to = None`、目標為來源資料夾、Cancel 關閉。
- 版本：`Cargo.toml` / `Cargo.lock` bump `0.6.0`。
- 文件：README（MVP 0.6、Shift+F5 功能、快捷鍵、58 測試、限制）、`docs/architecture.md`（Modal 表格 Transfer row、新增 5G、測試列表、Phase 2 / Phase 3 路線圖）、`docs/features.md`（File Operations row、Shift+F5 row、5G 參照）。

### 前一 session：MVP 0.5（Compare file lists，Shift+F2）

- `src/core/compare.rs` 新增 `compare_file_lists(left_dir, right_dir, show_hidden) -> io::Result<FileListComparison>`：非遞迴比較兩邊目前層級的一般檔案（資料夾 / symlink / 非 UTF-8 名稱略過；`show_hidden=false` 略過隱藏檔）、以小寫檔名聯集排序；分類 `left_only` / `right_only` / `left_newer` / `right_newer` / `size_diff_same_time`（兩邊都選取） / `same_files`；mtime 沿用 `sync::MTIME_TOLERANCE` 2 秒容忍。
- `src/core/sync.rs`：`MTIME_TOLERANCE` 改為 `pub const`。
- `src/panel.rs`：新增 `Tab::select_files_by_names(&[String]) -> usize`（取代既有選取、不分大小寫、只選非資料夾）。
- App：`start_compare_lists`（封存拒絕；先 refresh 兩面板；狀態列 `Compare lists: marked N left, M right (X identical)`）；`Key::F2` 的 Shift+F2 分支；工具列 `Compare Lists (Shift+F2)` 按鈕；說明文字。
- 測試：core `compare_file_lists_classifies_missing_newer_and_size_mismatch`、UI `compare_file_lists_marks_newer_and_missing_and_copies_marked`。
- 文件：README、`docs/architecture.md` 5F、`docs/features.md`。

### 更前一 session：MVP 0.4（Compare by content 與 Synchronize directories）

- Compare by content（Alt+C）：`src/core/compare.rs::compare_files`（位元組相同 / 文字 LCS 逐行 diff / 格式差異 / 二進位 offset / >4 MiB 摘要）、`start_compare`、`CompareDialog`、`render_compare_dialog`；測試 compare 核心 3 個、UI 1 個。
- Synchronize directories（Alt+S）：`src/core/sync.rs`（`validate_sync_roots`、`scan_sync`、`SyncItem` 動作循環、`execute_sync_controlled` 保留 mtime）、`start_sync_dirs`、`SyncDialog`、`JobKind::Sync` 背景工作；測試 sync 核心 4 個、UI 1 個。

## 4. 後續待辦（建議順序）

### 基本檔案管理功能補強清單（18 項，依序實作）

> 2026-12-27 盤點並排定以下 18 項基本功能（依依賴關係與風險分為六個波次），將按順序逐一完成、補齊測試並更新進度：

#### 波次 A：排序、導覽與連續選取
- [x] **#15 點「日期」或「大小」排序時預設降冪（最新／最大優先）**：初次點擊 `Date` / `Size` 改為降冪，`Name` / `Ext` 維持升冪，再次點擊切換方向。
- [x] **#16 `PageUp` / `PageDown` 依實際可視列數移動**：依面板實際可視列數（表格與縮圖皆適用）計算翻頁步長，取代寫死的 `20` 列。
- [x] **#6 縮圖檢視（Thumbnails）方向鍵導覽**：依網格實際欄數支援 `Left` / `Right`（單格）與 `Up` / `Down`（跨列）鍵盤導覽。
- [x] **#1 Shift + 點擊／Shift + 方向鍵連續區間選取**：維護選取錨點（anchor），支援 `Shift+Click` 與 `Shift+Up/Down/Left/Right/PageUp/PageDown/Home/End` 區間選取（表格與縮圖皆支援）。
- [x] **#18 左鍵單擊其他檔案時清除多選（可設定）**：於「設定 → 操作 → 滑鼠與選取」新增選項，允許選擇現代檔案管理員習慣（左鍵點擊未選取項目時清除既有選取）或維持 TC 累積選取習慣。

#### 波次 B：常用指令補齊、雙面板同步與底部命令列體驗
- [x] **#9 補齊已有底層但缺快捷鍵／選單的常用指令**：加入 `InvertSelection`（反選）、`ToggleShowHidden`（切換隱藏檔）、`OpenTerminal`（開啟終端機）至 `Command`、預設快速鍵與頂部選單列。
- [x] **#8 雙面板快速同步路徑與回根目錄**：新增 `Ctrl+Left` / `Ctrl+Right`（將游標資料夾或目前目錄開啟至左／右面板）、`SameFolder`（使對面面板切至同目錄）與 `Ctrl+\` 回磁碟／根目錄。
- [x] **#17 底部命令列 `Tab` 路徑補全與 `Ctrl+Enter` 插入檔名**：面板焦點按 `Ctrl+Enter`（`Ctrl+Shift+Enter` 為完整路徑）插入游標項目至命令列；命令列內按 `Tab` 依目前面板目錄補全檔名與路徑。

#### 波次 C：路徑列麵包屑、拖曳欄寬持久化與即時快速篩選列
- [x] **#3 路徑列麵包屑點擊（Breadcrumb Path Bar）**：路徑列改為可點擊的層級區段（本機／封存／遠端皆適用），點擊空白區、編輯鈕或快捷鍵切換文字輸入模式。
- [x] **#7 拖曳表頭調整欄寬持久化**：同步 `TableBuilder` 拖曳後的即時欄寬回 `prefs.col_width_*` 並寫入 `rscommander.ini`。
- [x] **#5 即時快速篩選列（非阻斷式 `Ctrl+S`）**：改為面板底部非阻斷式即時輸入過濾列（輸入即過濾、`Esc` 清空關閉、`Enter` 聚焦列表）。

#### 波次 D：資料夾大小顯示、分頁強化與 Branch View
- [x] **#4 資料夾大小直接顯示在列表 `Size` 欄（`Space` / `Alt+Shift+Enter`）**：背景計算單一或全部資料夾大小，於 `Size` 欄直接顯示並參與排序。
- [x] **#11 分頁基本補強**：支援鎖定分頁（Lock Tab，含設定持久化）、還原剛關閉的分頁（Reopen Closed Tab）與中鍵點擊資料夾開新分頁。
- [x] **#12 Branch View（分支攤平檢視，`Ctrl+B`）**：背景掃描並將目前目錄及子目錄的所有檔案攤平於面板內顯示與操作。

#### 波次 E：滑鼠拖放（Drag & Drop）
- [x] **#2 檔案滑鼠拖放（Drag & Drop）**：支援面板間、子資料夾與分頁標籤的應用程式內拖放複製／移動，以及從系統檔案管理員拖入外部檔案。

#### 波次 F：屬性修改、連結建立與操作復原
- [x] **#10 修改檔案屬性／權限／時間戳（Change Attributes / `chmod`）**：跨平台修改 Unix 權限／Windows 屬性與修改時間（支援遞迴套用）。
- [x] **#13 建立符號連結／硬連結（Create Symlink / Hardlink）**：跨平台建立檔案或資料夾的符號連結與硬連結對話框與指令。
- [x] **#14 操作復原（Undo，`Ctrl+Z`）**：支援復原最近的可逆檔案操作（單檔改名、多重改名、無覆寫移動、新建空資料夾、建立連結）。

---

**Release 前**（2026-12-25 檢查，目前不建議發佈）：

- 在 macOS 執行第 6 節的檢查，確認 `fix/safe-overwrite` 與 `chore/update-deps` 的改動（Windows 已通過第 6 節自動化檢查、Release 煙霧測試與目錄 Junction 覆寫測試）；Windows 另需實機測試檔案剪貼簿、檢視器關閉、磁碟插拔與升級 `eframe 0.38.1` 後的畫面操作。
- 補齊發佈流程：Windows 打包腳本、git tag、macOS 正式簽章與公證（目前只有 ad-hoc 簽章）、第三方授權聲明彙整（`install_linux.sh` 漏裝 `licenses/foxit-fonts.txt`）。
- 待確認：複製具名管道（FIFO）可能卡住且無法取消（由程式碼判斷，尚未實測）。

**其他待辦**：

0. **拆分 `app.rs`（進行中）**：把對話框搬到 `src/dialogs/`，每次一組、只搬不改邏輯。對話框已全部搬完，macOS 與 Linux 測試通過。面板繪製 `panel_ui`（原約 1,080 行）已拆成 8 個區塊函式並搬到 `src/app/panel_ui.rs`，macOS 與 Linux 測試通過。`app.rs` 19,259 → 約 13,630 行。表格與縮圖的檔案右鍵選單、點擊處理仍有重複，刻意未合併。搬移期間避免在其他機器同時改 `app.rs`。
1. **外掛與設定匯入**：`wincmd.ini` 目錄熱清單匯入已完成；其他設定（含 FTP 連線）暫不做，目前沒有使用需求。不做原版外掛 ABI（只適用 Windows，且會在程式內執行第三方程式碼）。
2. **封存與系統整合補強**：加密 ZIP / 7z 的建立、開啟與解壓已完成（見 `check_archive_password`）。維持擬物化圖示，不做原生 Shell icon。
3. **遠端連線進階補強**：`known_hosts` 主機金鑰驗證、下載續傳與上傳續傳皆已完成（見 `verify_host_key`、`PartialDownload`、`UploadMode`）。上傳的已知限制：唯讀檔、符號連結，以及不允許建立暫存檔或改名的伺服器仍為直接覆寫，中斷會損壞遠端檔案；取代後擁有者可能改為登入帳號，FTP 權限靠 `SITE CHMOD` 盡力還原；中斷後未再上傳的 `rscmd-part-*` 會留在伺服器上，直到之後有上傳在同一個資料夾完成，才刪除超過 7 天未更新的（`remove_stale_partials`）；`-old` 結尾的是使用者原檔備份，不會自動刪除。
4. **選單 / 系統匣驗證與補強**：macOS 已實測完成。尚需在 GNOME（AppMenu 擴充套件）、KDE（X11）與 KDE（Wayland，看面板是否顯示、點擊是否執行）實測全域選單。

## 5. 重要程式位置 / 架構速查

```
src/
  app.rs            egui UI、快捷鍵、`Modal` / `Outcome` 分派、背景工作、Quick View、Compare file lists、Shift+F5、慢點兩下就地編輯檔名
  app/panel_ui.rs   單一面板的繪製：分頁列、路徑列、檔案表格、縮圖、狀態列（只收集互動結果，最後由 `App::panel_ui` 套用）
  clipboard_keys.rs 依焦點把 Ctrl+X／C／V 分給檔案面板或文字框（egui Plugin）
  dialogs/          從 app.rs 拆出的對話框狀態與繪製：archive、checksum、compare、file_ops（建資料夾／建檔／刪除）、finder、hotlist、multi_rename、remote、simple（遮罩／篩選／磁碟機／歷史／訊息）、split、sync、transfer（複製／移動）
  settings_ui.rs    macOS 風格設定畫面（General / Display / Appearance / Operation / Tools & Viewer / Archives / Shortcuts 分頁與 AppPrefs）
  context_menu.rs   檔案列、路徑列、分頁列與空白區域右鍵選單
  panel.rs          Tab / Panel 狀態、ZIP 封存瀏覽、歷史、每目錄游標 / 選取記憶（含 select_files_by_names、compare_side）
  lister.rs         獨立 Lister／Quick View 視窗（多視窗 Viewport、文字搜尋、Hex、圖片縮圖與 Markdown 預覽、跟隨游標）
  viewer.rs         F3 / Quick View 文字、行索引、安全搜尋與 hex 載入
  mdview.rs         Quick View Markdown 預覽與 Mermaid SVG 點陣化（egui_commonmark + fermaid + resvg）
  keymap.rs         Command 列舉與 Keymap 快速鍵對照表、序列化 / 覆寫
  icons.rs          高解析內嵌 PNG 圖示主題（IconTheme）與 App Icon（AppIconStyle）＋ CPU SDF 備援光柵器、IconSet 貼圖管理
  skin.rs           擬物化外觀（淺色 / 深色）：漸層 mesh、光澤按鈕、工具列項目與背景、對話框按鈕 / 核取方塊 / 內凹文字框 / 狀態列
  transfer_queue.rs 背景作業佇列（Background Transfer Manager）：PauseGate、FIFO 佇列狀態機、工作執行緒與重試／移交邏輯
  i18n/
    mod.rs          tr! 巨集與語言狀態（AtomicU8）
    zh_tw.rs        繁體中文譯表與完整度測試
  core/
    mod.rs          匯出模組
    entry.rs        FileEntry / EntryKind / 屬性常數
    listing.rs      list_directory / ListOptions / SortColumn / SortOrder / sort_entries
    wildcard.rs     Windows 遮罩
    format.rs       大小 / 日期 / 屬性格式化
    ops.rs          copy / move / delete / recycle / mkdir / new file（含 controlled、validate_copy_to / collect_conflicts_to / execute_copy_to_controlled）
    rename.rs       多重改名規則、兩階段執行
    archive.rs      統一封存入口與 ZIP 瀏覽 / entry 讀取 / 解壓 / 壓縮（含 zip-slip 防護與跨平台編碼偵測）
    archive_ext.rs  7z（sevenz-rust2）、tar.zst / zst（zstd + tar）與外部 RAR 工具後端
    rar_builtin.rs  內建 RAR 讀取後端（unrar-rs）
    checksum.rs     SHA-256 / MD5 雜湊計算、校驗檔建立（單一／每檔獨立）與驗證（相容 GNU / BSD 格式）
    split.rs        檔案分割與合併（Total Commander `.001`/`.002`... + `.crc` 格式，支援依大小／預設／份數與 CRC-32 校驗）
    search.rs       遞迴檔名 / 內容搜尋
    clipboard_linux.rs Linux 檔案剪貼簿（Wayland data-control / X11 CLIPBOARD、格式編解碼）
    compare.rs      Compare by content（compare_files、pick_compare_pair 選取配對）+ Compare file lists（compare_file_lists）
    sync.rs         Synchronize directories（MTIME_TOLERANCE 2 秒容忍已 pub 供 compare 共用）
    platform.rs     Win32 FFI 與 unix_impl（磁碟 / 磁碟區、開啟 / 編輯、回收筒 / ~/.Trash、剪貼簿 / JXA、時間、path_key）
    remote.rs       遠端連線核心（FTP / FTPS via suppaftp+rustls、SFTP via russh+russh-sftp、串流上傳下載、遞迴刪除與 loopback MockFtpServer）
    config.rs       rscommander.ini（含 font_family / font_size / font_bold / panel_bg / text_color / selection_color）
    fonts.rs        系統字型列舉（Windows / macOS / Linux 目錄）+ TrueType/OpenType `name` 表解析（家族 / 子家族與 find_style_variant / find_bold_variant）
docs/
  reverse-engineering.md
  architecture.md   （5G Shift+F5；5H 設定畫面；5I Compare 多選取；5J Mark newer hide same；5K 圖示；5L macOS 平台層；5M 擬物化工具列；5N 擬物化對話框）
  features.md
```

- 快捷鍵：`Alt+C` start_compare；`Alt+S` start_sync_dirs；`Alt+O` start_settings；`Ctrl+D`/`Cmd+B` start_hotlist；`Ctrl+F`/`Cmd+K` Remote Connections；`Ctrl+Shift+F`/`Cmd+Shift+K` Disconnect Remote；`Ctrl+Shift+B`/`Cmd+Shift+B` Background Transfer Manager；`Ctrl+F1`/`F2`/`Shift+F1` 檢視模式；`Shift+F2` start_compare_lists；`Shift+F5` start_copy_in_place；`Alt+F7` Finder；`Alt+F5` Pack Archive；`Ctrl+Y` Quick View。
- Compare by content 選取配對：`core/compare.rs::pick_compare_pair(left: &CompareSide, right: &CompareSide, active_is_left: bool) -> Result<ComparePair, ComparePickError>`；`CompareSide { selected, cursor: CursorTarget, files }`、`CompareFile { name, path }`、`CursorTarget::{Empty, NotAFile, File}`；`panel.rs::Tab::compare_side()` 從面板 entries 建構（`selected` / `files` 依顯示順序、只含一般檔案）；`start_compare` 直接呼叫並將 `ComparePickError` 轉為狀態列錯誤。
- 設定畫面：`Modal::Settings(Box<SettingsDialog>)`（七大分頁：`General / Display / Appearance / Operation / Tools / Archives / Shortcuts`）；`Outcome::Settings(Box<SettingsSave>)` → `App::save_config` 立即寫檔；`DisplaySettings` 含 `family / size / bold / italic / theme / dark_theme / theme_mode / icon_theme / app_icon / language / show_hidden / dirs_first / prefs`；字型以 `fonts::find_style_variant` 匹配粗體／斜體字型檔，找不到時優雅退回並提示。
- 對話框元件一律用 `skin::button` / `button_tone` / `enabled_button` / `checkbox` / `field` / `field_sized` / `dialog_header_strip`，不要再用 `ui.button` / `ui.checkbox` / `ui.add(TextEdit)`。
- 擬物化外觀（`src/skin.rs`）：`Tone::{Silver, Blue, Red, Green}`；`bar_button(ui, icons, Option<Icon>, text, tone, a11y)`、`tool_item(ui, icons, icon, label, a11y)`、`separator`、`with_toolbar_background`、`header_shape`、`selection_shape`、`dialog_header_strip`。自訂按鈕都設 `WidgetInfo::labeled(Role::Button, a11y)`，測試以 a11y 字串（例如 `Compare (Alt+C)`）查詢，改按鈕時保持字串不變。
- 圖示（`src/icons.rs`）：`Icon`（46 種，`Icon::ALL`）、`icon_for_extension`、`IconSet::paint(painter, rect, icon, dimmed, link)` / `image(icon, size)`、`Canvas`（SDF fill / fill_soft / stroke / transformed）、`app_icon_rgba(size)`；新增圖示要在 `draw_tool_icon` 或 `draw_page_decoration` 加分支並加進 `Icon::ALL`（測試會檢查每個圖示有可見像素）。
- `TransferDialog.rename_to: Option<String>`：Some = 同目錄複製改名模式（視窗標題 `Copy (same folder)`、欄位 `New name:`、`Folder: ...`）；None = 一般複製 / 移動到 `dest_dir`。
- `Outcome::Transfer { kind, panel, sources, dest_dir, policy, cut_after_success, rename_to, enqueue }`；依 `enqueue` 走 `enqueue_transfer` 或 `spawn_transfer_foreground`（皆共用 `transfer_queue::spawn_transfer_worker`）。
- `validate_transfer_target(dialog) -> Result<(PathBuf, Option<String>), String>`：改名模式回 `(base_dir, Some(trimmed))`；一般模式回 `(dest, None)`。
- `Tab::targets()`、`Tab::select_by_mask()`、`Tab::select_files_by_names()`、`Tab::deselect_all()`、`Tab::selected_count()` 在 `src/panel.rs`。
- `compare_file_lists` 回傳 `FileListComparison { left_only, right_only, left_newer, right_newer, size_diff_same_time, same_files }`；`left_selection_names()` / `right_selection_names()` 產生各側選取清單。
- `src/core/ops.rs::remove_path` 與 `src/core/sync.rs` 的 `MTIME_TOLERANCE` / 檔案掃描可參考重用。
- 新增 Modal 要同時更新：`enum Modal`、`render_modal` dispatch、Escape 取消邏輯（若有背景執行緒）、`modal_ui` outcome 處理、測試。

## 6. 建置 / 測試環境

macOS（目前）：

```bash
cargo fmt --check
cargo test --offline
cargo build --release --offline
```

- macOS 上要用桌面自動化截圖時，未打包的執行檔不會出現在應用程式清單；可臨時建一個 `.app`（`Contents/MacOS/rscommander` + 含 `CFBundleIdentifier` 的 `Info.plist`）再用 `open -n` 啟動。

Windows：

用 PowerShell 可直接執行 cargo。Git Bash 必須先把 MSVC `link.exe` 放到 PATH 最前面，否則會找到 Git 的 `/usr/bin/link.exe`：

```bash
export PATH="/c/Program Files/Microsoft Visual Studio/18/Professional/VC/Tools/MSVC/14.52.37025/bin/HostX64/x64:$PATH"
cargo fmt --check
cargo test --offline
cargo build --release --offline
```

- Rust 版本：1.100.1 / cargo 1.100.1；eframe 0.38 / egui_extras 0.38 / edition 2024（`unrar-rs` 需 rustc >= 1.97.1）。
- 離線 `Cargo.lock` 已存在；相依：`eframe`（wgpu, default_fonts, system_fonts, clipboard）、`egui_extras`、`egui_commonmark 0.27`（vendor 修補行高於 `vendor/egui_commonmark_backend/`）、`fermaid 0.5.2`、`resvg 0.51`、`zip 9.10`（deflate-flate2）、`flate2 =1.1`、`image =0.25.10`（png/jpeg/gif/bmp/webp）、`libc 0.2`（僅 unix）；dev: `egui_kittest 0.38`。
- Release 煙霧測試（PowerShell）：

```powershell
$p = Start-Process -FilePath 'D:\Git\RSCommander\target\release\rscommander.exe' `
  -ArgumentList 'D:\Desktop\TotalCMD','D:\Git\RSCommander' `
  -WorkingDirectory 'D:\Git\RSCommander' -PassThru
Start-Sleep -Seconds 4
$p.Refresh()
Write-Output ("alive=" + (-not $p.HasExited) + " title=" + $p.MainWindowTitle + " responding=" + $p.Responding)
if (-not $p.HasExited) { $p.CloseMainWindow() | Out-Null; Start-Sleep -Seconds 2; if (-not $p.HasExited) { $p.Kill() } }
```

測試後刪除 `target/release/rscommander.ini`（若產生）。

## 7. 已知測試注意事項（egui_kittest）

- 真實剪貼簿測試預設略過：`cargo test --lib real_clipboard_round_trip -- --ignored`。會覆寫目前的剪貼簿，請在隔離的工作階段執行（例如 `WLR_BACKENDS=headless sway`）；取消 `WAYLAND_DISPLAY` 可改測 X11。
- 不要對 `target/debug/deps/rscommander-*` 逐一執行 `--list`：其中也有正式的 App，會直接開出視窗。

- 選單列測試：`Button::shortcut_text` 會讓無障礙 label 變成 `名稱 快捷鍵`；選取狀態用 `accesskit_node().toggled()` 讀取（需 `use egui_kittest::kittest::NodeT`）；停用狀態用 `accesskit_node().is_disabled()`。
- 測試要避免依賴檔名大小寫行為，改用 `CASE_INSENSITIVE_FS` 分平台。
- 測試版面位置時不要依賴本機磁碟機數量（`App::drives` 讀的是真實磁碟機，數量會影響路徑列換行），先固定 `harness.state_mut().drives`。

- `harness.get_by_role_and_label(egui::Role::Button, "...").click()` 一般可用。
- 新建立的 `egui::Window` 常需要多 `harness.step()` 一次，AccessKit tree 才會有該視窗節點；若 query 找不到剛出現的 modal，先加一步 `step()`。
- Window 內不要用首幀未定的 `ui.available_height()` 直接算大表格高度（曾把視窗撐到畫面外、AccessKit 節點消失）；用固定高度 + `ui.set_min_height(...)`。
- `TableBuilder::scroll_to_row` 比在 row 內 `response.scroll_to_me()` 安全（避免 NaN max_rect panic）。
- 對話框底部操作區若動態出現，記得保留固定高度，否則結果出現後視窗高度不變會裁切按鈕（Finder 曾遇過）。
- 對話框內容在第一幀改變高度時（例如 Transfer 對話框從輸入目標變成衝突清單），點擊新出現的按鈕前多跑一次 `harness.step()`（`shift_f5_validates_new_name_and_handles_conflict` 與 `compare_file_lists_marks_newer_and_missing_and_copies_marked` 都在衝突清單出現後多跑一幀才點 `Overwrite all`）。
- 測試結束記得 `drop(harness)` 再刪 temp dir，避免 Windows 檔案鎖定。
- `egui_kittest` 的缺字政策是 `Panic`：套用使用者字型後，若 UI 有該字型沒有的字元會 panic。設定畫面的字型測試因此挑 Arial / Consolas / Segoe UI 等 ASCII 完整字型。
- `ctx.set_fonts` 會在下一幀才生效（`egui::Context::set_fonts` 延後到下一個 pass 套用），因此設定畫面套用字型後當幀仍用舊字型渲染，無妨。
- （Windows）桌面自動化（Computer Use）注意：`computer_app_state` 的視窗截圖與實際畫面有約 17–20 px 的垂直偏移（視窗含標題列），用視窗截圖座標點擊會偏高而點不到按鈕；改用 `computer_desktop_state` 的整個桌面截圖（1920x1080，與實際螢幕 1:1）以 `scope: "desktop"` 點擊才準確。
- （Windows）同一點：`SendInput` 送出的按鍵會遺失 Alt/Ctrl 修飾鍵（Alt+O 變成純字元 o，觸發 quick search）；要驗證快捷鍵得改用程式內狀態或改由按鈕點擊驗證。

## 8. 目前測試分佈（Linux 438 / Windows 388；macOS 見第 2 節）

- 檔案覆寫安全（`core::ops`／`core::platform`）新增 9 個：中途取消（檔案與資料夾互相取代、新檔案）、來源無法讀取（Unix）、唯讀目標、檔案與資料夾互相取代、保留修改時間、經 symlink／Windows 目錄 Junction 指向同一資料夾（跨平台共用）、Windows 目錄 Junction 的 `is_same_entry`／`is_same_or_inside`、硬連結（Unix）、跨檔案系統移動（只在 Linux，用 `/dev/shm`；找不到第二個檔案系統時略過）。
- 右鍵選單新增 10 個：檔案、空白區、分頁與路徑列選單的啟用狀態與動作（`context_menu` 8 個），以及實際右鍵刪除／移動的對象與目標面板（`app` 2 個）。「貼上」「開啟終端機」「在檔案管理員中顯示」只測到送出動作，未實際執行。
- `archive_ext` 新增 20 個：失敗／取消時保留既有檔案、不安全項目與連結、衝突規則、RAR 清單解析、外部工具輸出與取消；並修正 tar.zst 打包中取消卡住、檔案變動造成封存檔損壞、外部工具大量輸出時互等。
- 設定視窗（`settings_ui`）新增 18 個，直接繪製對話框、不經過 `App`：還原預設（每個欄位恰好由一個分頁還原；介面語言不還原）、OK／Cancel 結果、各分頁的連動與停用、快速鍵過濾與增刪。並修正 2 個 bug：快速鍵搜尋框輸入第一個字後失去焦點（清除鈕改變了輸入框的自動 ID，改用固定 ID）；等待按鍵時切換分頁不會取消等待。
- 外部 RAR 流程：`list_rar_entries_with`、`read_rar_entry_with`、`extract_rar_with` 可直接指定工具，測試用假工具腳本，不碰全域設定與系統程式。清單用 `unrar l -v` 並依行格式判讀，不受 unrar 語言影響；時間只到分鐘。太舊的 unrar（實測 3.00 beta）表格格式不同，不支援；不支援加密的 RAR。
- 內建 RAR（`rar_builtin`）9 個：RAR4／RAR5、固實、重複檔參照、兩種分割檔命名、加密內容與檔名、不安全路徑、衝突規則、取消與損毀。樣本在 `tests/fixtures/rar/`（用官方 `Rar.exe` 製作，`unsafe.rar` 為手工產生）。另以 9 個封存檔與 UnRAR 7.30 比對清單、時間與解壓內容，結果一致（臨時測試，未納入）。
- 內建 RAR 限制：字典大於 256 MB 的封存檔會回報錯誤，需改用外部模式；符號連結會略過。
- 關閉多個分頁新增 1 個：右鍵「關閉其他分頁」「關閉右側分頁」後，沒有分頁使用的遠端連線會斷開，仍在使用的保留（`app`）。
- 縮圖檢視新增 1 個：卡片點擊、Ctrl 點選、檔案／空白處右鍵選單與雙擊開啟（`app`）。
- 分頁拖放新增 2 個：分頁移動／移出／插入（`panel`）與滑鼠拖放（`app`）。
- 選單功能新增約 43 個：選單樹結構（`menu`，含分隔線與系統匣）、視窗內選單列（`menubar`，kittest 實際開選單）、D-Bus 選單（`menu_dbus`：dbusmenu / GMenuModel / Actions 簽章與內容、事件與喚醒）、X11 註冊（`menu_x11`：視窗 ID 與屬性）、半寬視窗工具列回歸測試與大小寫平台測試。

- Background Transfer Manager 新增 8 個：暫停閘門阻塞／喚醒、FIFO 排隊／上下調序／移除、失敗重試、取消自動推進下一筆（`transfer_queue` 4 個），以及多筆非阻斷入列、前景暫停與轉背景移交、佇列未完成關閉確認、狀態列徽章可視範圍與修飾鍵／長檔名回歸（`app` 4 個）。
- 0.13.0 新增 13 個：7z / tar.zst / zst / 假外部 RAR 打包與各外部 RAR 清單 parser（`archive` / `archive_ext`）、目錄熱清單跳轉與持久化、三種檢視模式與自訂欄位持久化、字型斜體與工具列／面板分割比例設定 UI、擬物化對話框漸層標題條（`skin`）。
- 0.12.0 時期（187 個）：獨立 Lister 視窗（7 個）、慢點兩下就地改名與非連續多選（5 個）、分割合併（18 個）、SHA-256/MD5 校驗（20 個）、回收筒逐項進度與取消（1 個）、i18n / keymap / 設定與進階搜尋等（32 個）及早期 core / panel / UI 測試。

## 9. 其他已知限制 / 下一階段可選

- 尚未做：`wincmd.ini` 熱清單以外的設定匯入。
- 決定不做：原生 Shell icon、WLX/WCX/WFX/WDX 外掛 ABI；Synchronize directories 維持略過 symlink，只顯示略過數量。
- Compare by content 現況：原版四條選取規則均已支援（`pick_compare_pair`）；一次只顯示一組配對；同名比對沿用 `eq_ignore_ascii_case`。
- Shift+F5 限制：單選才可改名（多選沿用目標資料夾模式）；不支援封存內使用。
- 設定畫面限制：已完整提供七大分頁（含斜體、工具列自訂、自訂欄位與各面板檢視／分割比例）；只影響比例字型（等寬字型維持內建）；粗體／斜體依賴同家族有安裝對應字型檔，找不到時優雅退回並提示。
- Linux 跨磁碟區丟垃圾桶：改用該磁碟區的 `.Trash/<uid>` 或 `.Trash-<uid>`（`TrashBin::open_on_volume`）；無法建立時回報錯誤，不會改為永久刪除。
- macOS 跨磁碟區丟垃圾桶：`rename` 傳回 `EXDEV` 時改用 `NSFileManager.trashItemAtURL`，移到該磁碟區的 `.Trashes/<uid>`；失敗時回報錯誤，不會改為永久刪除。測試會用 `hdiutil` 掛載暫時的映像檔。磁碟第一次建立 `.Trashes` 時，Finder 的垃圾桶可能要重新掛載後才顯示該項目；之後會立即顯示。實體隨身碟尚未測試。
- Lister 用延遲型子視窗（`ListerHandle`），主視窗隱藏時仍可操作與關閉；「跟隨游標」模式的重新載入仍要等主視窗出現。關閉靠 `ListerHandle::detach` 利用 egui 移除子視窗的規則，升級 egui 時留意 `hidden_main_window_does_not_block_closing` 測試。macOS 已實機驗證；Linux Wayland 已於 2026-12-25 修正並驗證（見第 3 節），macOS 也已複測此修正，Windows 尚未驗證。
- 面板自動更新：`core/watch.rs` 的 `DirWatcher` 在背景每秒掃描兩側作用中分頁的資料夾（掃描慢時自動拉長間隔），有變化才重新讀取；對話框、選單、改名或按住滑鼠時延後。封存檔、遠端與搜尋結果不監看。測試中預設不啟動，需要時呼叫 `start_dir_watcher`。
- 磁碟列自動更新：`core/watch.rs` 的 `spawn_drive_watcher` 用獨立執行緒每 2 秒比對磁碟根目錄清單，掛載或卸載後才送出新清單；按住滑鼠時延後套用。macOS 已用映像檔確認偵測；Linux 已用 tmpfs 掛載確認；Windows 已通過編譯與自動化測試，尚未實機插拔確認。
- 回收筒：Windows 已改用 `IFileOperation` 支援單一大型資料夾內進度與即時取消；macOS / Linux 取消在頂層項目之間生效；macOS 檔案剪貼簿依賴 `osascript`。

## 10. 建議給下一個 session 的開場

> 請接手 `/Users/tenyi/Projects/RSCommander`（Rust 乾淨室重製 Total Commander 風格檔案管理器，git repo，macOS；回覆、思考與文件一律用繁體中文，UI 字串只用 ASCII）。
> 目前版本 0.15.1（edition 2024）、`cargo test --lib` 通過數 Windows 425 / macOS 425（0.15.0） / Linux 438（0.14.0）；新工作請先開分支。先讀 `Handoff.md`（第 4 節待辦、第 7 節 egui_kittest 注意事項）與 `src/icons.rs`。
> 使用者偏好 3D 寫實 / iOS 5 擬物化風格；背景作業佇列（Background Transfer Manager）、多格式封存（ZIP/7z/tar.zst/zst/RAR）、目錄熱清單、自訂欄位與檢視模式、獨立 Lister 視窗與七大分頁設定均已完成。
> 完成後更新 README、`Handoff.md` 與版本號；驗證 `cargo fmt --check`、`cargo test --offline`、`cargo clippy --all-targets --offline -- -D warnings`、`cargo build --release --offline`。
