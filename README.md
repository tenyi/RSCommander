# RSCommander

**繁體中文** | [English](README.en.md) | [简体中文](README.zh-CN.md)

以 **Rust** 製作雙面板檔案管理器（clean-room 實作，支援 Windows、macOS 與 Linux）。

## 目前狀態：0.17.4（Windows、macOS、Linux 都會自動編譯並執行測試）

> 0.16.0 與 0.17.x 的多數新功能只在 macOS 實際操作過；Windows 與 Linux 只跑過自動測試。

### 核心瀏覽與檢視模式
- **雙面板**：左 / 右面板、可拖曳分隔線、可於設定調整分割比例（20%–80%）、作用中面板高亮、`Tab` 切換。
- **目錄瀏覽與目錄熱清單**：磁碟機下拉選單（可於設定改為整排按鈕）、路徑輸入（`Enter` 前往、`Esc` 還原）、上層 / 上一頁 / 下一頁歷史、`..` 項目、重新整理（`F2` / `Ctrl+R`）、其他程式改動檔案時自動更新、**目錄熱清單（`Ctrl+D` / macOS `Cmd+B`、工具列書籤鈕或路徑列 `*`）** 支援即時過濾、鍵盤跳轉、單／雙面板一鍵加入、編輯、排序與持久化；「管理」中可匯入 Total Commander `wincmd.ini` 的目錄熱清單。
- **三種面板檢視模式（各面板獨立切換與記憶）**：
  - **Full（完整詳細，`Ctrl+F2`）**：支援自訂欄位顯示、順序調整與寬度（Ext / Size / Date / Attr），支援表頭拖曳調整寬度與點標題排序。
  - **Brief（精簡，`Ctrl+F1`）**：僅顯示圖示與檔名，最大化清單寬度。
  - **Thumbnails（縮圖網格，`Ctrl+Shift+F1`）**：虛擬化卡片網格，圖片背景非同步解碼縮圖（96×96 LRU 快取，主執行緒零阻塞），非圖片顯示 3D 大圖示，支援單擊、多選、雙擊開啟與右鍵選單。
- **目錄記憶**：離開資料夾或切換分頁時記住游標項目、選取集合與精確捲動位置，返回時自動還原。
- **儲存／還原選取（`Alt+Shift+M` / `Alt+Shift+R`）**：記住選取的檔名，可在同一個或另一個資料夾還原；結束程式後不保留。
- **選取與就地改名**：`Insert` / `Space`、`Ctrl/Cmd` 點擊非連續多選、`Ctrl+A`、`+` / `-` 依遮罩、`Alt+Plus` / `Alt+Minus` 同副檔名、右鍵選單與 Total Commander 右鍵選取模式；支援**慢點兩下檔名就地編輯更名**（檔案預選主檔名，可於設定開關）。
- **快速搜尋 / 快速篩選 / 分頁**：直接打字前綴跳轉、`Ctrl+S` 遮罩篩選；`Ctrl+T` / `Ctrl+Shift+T` / `Ctrl+W` / `Ctrl+Tab` / `Ctrl+Up` 多分頁管理與分頁右鍵選單；支援中鍵關閉分頁，分頁上的關閉鈕預設隱藏，可於設定開啟。

### 背景檔案操作
- **背景執行緒 + 進度視窗 + 取消 + 離開確認**：複製、移動、刪除（含回收筒／垃圾桶逐項進度與取消）、封存解壓／壓縮、校驗檔建立／驗證、分割／合併皆在背景執行；視窗關閉時若仍有作業進行會先顯示確認提示。
- **F5 複製 / 解壓**與 **Shift+F5 同目錄複製改名**：複製單一檔案時可直接在目標路徑改檔名；衝突清單支援逐項核取 / Overwrite all / Skip all / Cancel。
- **複製後驗證（設定 > 操作，預設關閉）**：寫入後重新讀取目標並比對 CRC-32，不同時回報錯誤並保留原有檔案。
- **F6 移動 / 改名**、**Shift+F6 同目錄改名**、**F7 / Shift+F7 新資料夾**、**Shift+F4 新文字檔**、**F8 / Delete 移至垃圾桶／回收筒**、**Shift+F8 永久刪除**。
- **多重改名工具（Ctrl+M）**：`[N]` / `[E]` / `[C]` 與修改時間 `[YYYY]` `[MM]` `[DD]` `[hh]` `[nn]` `[ss]` 規則、搜尋取代（可用正則表達式與 `$1` 群組）、前後綴、大小寫轉換、即時預覽、兩階段交換改名，規則可存成預設組。
- **檔案剪貼簿（Ctrl+C / Ctrl+X / Ctrl+V）**：Windows `CF_HDROP`、macOS JXA / `NSPasteboard`、Linux Wayland data-control / X11 `CLIPBOARD`（含 GNOME 與 KDE 的複製／剪下標記）與系統檔案管理員互通。

### 背景作業佇列（Background Transfer Manager，`Ctrl+Shift+B` / macOS `Cmd+Shift+B`）
- **非阻斷入列**：複製、移動、封存解壓與封存打包對話框可按 `Queue`（`F2`）直接加入 FIFO 背景佇列；執行中的前景作業也可一鍵轉為 `Background`。
- **循序執行**：同時只跑一個大量 I/O 作業，避免互搶磁碟頻寬。
- **暫停／恢復**：前景進度視窗與佇列都提供 `Pause` / `Resume`，在每個檔案與每個 64 KiB 區塊邊界即時生效。
- **佇列管理**：待執行項目可調整順序、移除；可取消目前作業；失敗或取消的作業可重試；保留最近 50 筆歷史紀錄。狀態列顯示動態徽章，關閉視窗時若仍有作業會先確認。

### 遠端連線（FTP / FTPS / SFTP / SMB，`Ctrl+F` / macOS `Cmd+K`）
- **連線管理員**：儲存多組連線設定（主機、連接埠、使用者、協定），工具列 `Remote` 鈕或選單開啟；`Ctrl+Shift+F`（macOS `Cmd+Shift+K`）中斷連線。
- **協定**：FTP 與 Explicit FTPS（`suppaftp` + `rustls`）；SFTP（`russh` + `russh-sftp`，支援密碼與私鑰認證）；SMB（`smb://`，路徑列直接輸入或透過連線管理員開啟，優先使用系統原生掛載，無法使用時自動退回純 Rust `smb2` 連線）。FTPS 可於連線設定明確勾選接受自簽憑證。下載中斷後再次下載同一個檔案即可續傳，完成前不會動到本機既有檔案。
- **遠端分頁**：以虛擬分頁瀏覽遠端目錄，支援建立資料夾、改名與就地改名、遞迴刪除，以及 `F3` 預覽遠端檔案前綴。
- **上傳與下載**：整合背景作業佇列，串流傳輸並可暫停、取消。上傳先寫入遠端暫存檔（`rscmd-part-*`），完成後才取代原檔；中斷後再次上傳同一個檔案即可續傳。之後上傳到同一個資料夾並完成時，會自動刪除其中超過 7 天未更新的暫存檔。
- **安全**：密碼與私鑰口令僅存於記憶體，絕不寫入 `rscommander.ini`，也不會出現在 `Debug` 日誌；所有遠端檔名在組成路徑前都會驗證不含 `/`、`\`、`\0`、`..` 與換行字元，防止路徑穿越與 FTP 指令注入。

### 多格式封存（ZIP / 7z / tar / gz / bz2 / xz / zst / RAR）
- **純 Rust 內建開放格式**：
  - **ZIP（`.zip`）**：`zip` crate（Stored / Deflate），支援跨平台檔名編碼偵測（UTF-8 / `chardetng` Big5/GBK/Shift-JIS / CP437）、Unicode NFC 正規化與 `__MACOSX` 過濾；可瀏覽、檢視與解壓加密 ZIP（AES / ZipCrypto，密碼只存於記憶體），也可建立 AES-256 加密 ZIP（只加密內容，檔名仍可見）。
  - **7z（`.7z`）**：`sevenz-rust2` 純 Rust 支援瀏覽、單檔讀取、解壓與壓縮（LZMA2 / COPY，支援選填 AES-256 密碼加密）；可開啟與解壓加密 7z，包含檔名清單也加密的檔案（密碼只存於記憶體）。
  - **tar 系列（`.tar`、`.tar.gz` / `.tgz`、`.tar.bz2`、`.tar.xz`、`.tar.zst`）與單檔壓縮（`.gz` / `.bz2` / `.xz` / `.zst`）**：瀏覽、單檔讀取與解壓；可建立 tar、tar.gz、tar.xz、tar.zst 與 zst，bz2 只能讀取。大型壓縮 tar 在背景讀取清單。
- **RAR（`.rar`）**：
  - **壓縮與加密**：透過外部 `rar` 程式執行（支援 `-hp` 檔頭與資料加密，可於「設定 > 壓縮與封存」指定路徑或自動偵測）。
  - **瀏覽與解壓**：預設使用內建的 `unrar-rs`（支援 RAR4 / RAR5、加密、固實與分割檔），也可在「設定 > 壓縮與封存」改用外部 `unrar` / `rar`（不支援加密的 RAR）。
- **測試封存檔（`Alt+Shift+F9`）**：解開全部內容並核對校驗碼，不寫入磁碟，並列出損壞的項目。
- **安全防護**：所有封存解壓均強制執行 zip-slip 路徑正規化檢查、禁止穿越既有 symlink 父目錄與宣告大小上限檢查；寫入封存先寫暫存檔再原子替換，取消或失敗不破壞既有檔案。

### 獨立 Lister 視窗與 Quick View（F3 / Ctrl+Y）
- **獨立 Lister 視窗（F3）**：以原生多視窗開啟非阻斷式檢視器（最多 16 個，同檔案聚焦重載），支援 **Preview**（圖片（含 SVG、TIFF、ICO）／Markdown＋Mermaid 圖表／HTML 閱讀內容，深淺色同步）／**Text**（虛擬化換行、即時搜尋 `Find` / `Aa` / `Prev` / `Next`、手動選擇編碼）／**Hex**（前 64 KiB）即時切換、Reload 與「跟隨游標（Follow cursor）」。
- **內嵌 Quick View（Ctrl+Y）**：在另一面板即時預覽文字、圖片、Markdown＋Mermaid、HTML、資料夾與封存檔摘要，頂部提供 `Pop out` 一鍵彈出為獨立跟隨視窗。也可在設定的 Tools & Viewer 分頁改為預設在獨立視窗開啟。
- **文件預覽（Quick View 與 Lister 共用）**：PDF（逐頁繪製、縮放）、Excel／ODS（`xlsx`/`xlsm`/`xlsb`/`xls`/`ods`，工作表分頁與格線）、Word（`docx`）與 PowerPoint（`pptx`，只列出文字、表格與圖片）。背景載入，不需要安裝 Office 或其他程式；Lister 的 Text 模式可搜尋擷取出的文字。

### 內建編輯器（F4）
- **以獨立行程執行**：在游標檔案按 F4 開啟新視窗，也可執行 `rscommander --edit <檔案>`；關閉視窗即釋放編輯器使用的記憶體，不影響主程式。
- **編輯**：語法上色、復原／重做、縮排、搜尋與取代（可區分大小寫、可用正則表達式），支援輸入法。
- **編碼與換行**：自動偵測並可切換編碼（UTF-8、UTF-16、Big5、GB18030、Shift_JIS 等）與換行格式；目標編碼無法表示的字元會拒絕儲存，不會悄悄換成其他字元。
- **安全儲存**：先寫入暫存檔再取代原檔並保留權限；檔案被其他程式修改時會先詢問；關閉視窗或結束程式時提示未儲存的變更。
- **改用外部編輯器**：在「設定 > 工具與檢視」取消勾選「用內建編輯器編輯檔案（F4）」。先前已設定外部編輯器的使用者會維持原設定。

### 搜尋、比較、同步與工具
- **Find Files（Alt+F7）**：名稱遮罩、內容搜尋（兩者皆可用正則表達式）、進階條件（日期區間 / 不早於 / 檔案大小上下限 / 屬性篩選）、背景取消、**Feed to listbox** 送至面板清單，並支援在搜尋結果直接以獨立 Lister 視窗檢視。
- **找重複檔**：在 Find Files 勾選「找重複檔」，依大小與 SHA-256 內容比對並分組列出，可送至面板清單後自行處理；空檔案與硬連結不列入，不會自動刪除。
- **自訂工具列按鈕**：在「設定 > 工具與檢視」新增外部命令，可用 `%1`（游標檔案）、`%s`（選取項目）、`%d`（目前資料夾）、`%t`（另一面板資料夾）；直接執行程式，不經過 shell。
- **Compare by content（Alt+C）**：完整支援四條選取配對規則，也可比對封存檔內的檔案（唯讀）。在獨立視窗並排顯示，也可執行 `rscommander --compare <左> <右>`：
  - **差異**：行內差異標紅、`F8`／`F7` 跳到下一個／上一個差異、下方並列目前這一列的左右內容；可左右或上下排列，字型與大小可調。
  - **選項**：區分大小寫、忽略重複的空白字元（連續空白視為一個，不計行首行尾空白）、忽略頻繁出現的行（空行、單獨的括號等不當作對齊依據，內容不同仍算差異）。選項存在 `rscommander-compare.ini`。
  - **編輯**：編輯模式、把差異複製到左邊或右邊、復原、搜尋、切換兩側編碼；儲存規則與內建編輯器相同，保留編碼與換行格式。
  - **二進位**：以十六進位逐位元組比對，不限檔案大小；非文字檔會自動切換。
  - **改用外部工具**：在「設定 > 工具與檢視」取消勾選「用內建比對工具比對檔案」，再選擇 WinMerge、Beyond Compare、DiffMerge、KDiff3、Meld 等已安裝的工具，或自行輸入命令列（`%1` 為左側檔案、`%2` 為右側檔案）。
- **Synchronize directories（Alt+S）**：背景掃描與執行（支援子資料夾與內容比對），動作循環切換與保留 mtime；可建立／刪除單側空資料夾，刪除預設移至資源回收筒／垃圾桶。
- **Compare file lists（Shift+F2）**、**含子資料夾（Alt+Shift+F2，背景掃描並標記有差異的資料夾）** 與 **Mark newer, hide same（Ctrl+Shift+F2）**；**列出差異（Alt+Shift+C）** 另開清單顯示每項差異的原因，可篩選並讓兩側游標跳到該項目。
- **SHA-256 / MD5 校驗檔（Ctrl+Shift+H / Alt+Shift+H）**：單一或每檔獨立建立（遞迴資料夾）、相容 GNU / BSD 校驗檔驗證與錯誤篩選報告。
- **檔案分割與合併（Ctrl+Shift+S / Alt+Shift+S）**：Total Commander `.001`/`.002`… + `.crc` 格式，複用 `flate2::Crc` 計算 CRC-32，支援常用預設／自訂大小／依份數平均分割。

### 選單列與系統匣（跨平台原生選單）

- **統一選單樹（`src/menu.rs`）**：檔案 / 編輯 / 檢視 / 選取 / 工具 / 選項 六個頂層選單，
  涵蓋全部 94 個指令，與工具列、快速鍵共用同一套 `Command` 與 i18n 文案。
- **視窗內選單列（Linux / Windows）**：以 egui `MenuBar` 繪製，顯示快捷鍵提示、
  未勾選檔案時指令作用於游標所在項目，目前不能執行的指令會變灰並提示原因，並為目前的檢視模式打勾。
- **macOS 原生選單列**：`muda` 建立 `NSMenu` 掛到 `NSApp`，螢幕最上方即出現系統選單列
  （含 Apple 應用程式選單、⌘, 設定、⌘Q 結束）；其餘快捷鍵仍由 egui 處理，
  避免 AppKit 吃掉按鍵後文字框無法複製貼上。
- **Linux 全域選單（D-Bus，實驗性）**：在 session bus 上以 `org.rscommander.RSCommander` 匯出
  `com.canonical.dbusmenu`（`/MenuBar`）、`org.gtk.Menus`（`/org/rscommander/MenuBar`）與
  `org.gtk.Actions`（`/org/rscommander`）；選單點擊會回到主迴圈執行既有指令。
  - **X11（含 XWayland）**：啟動後自動向桌面環境註冊——寫入視窗屬性
    （KDE 的 `_KDE_NET_WM_APPMENU_*`、GNOME 全域選單擴充套件讀取的 `_GTK_*`），
    並呼叫 `com.canonical.AppMenu.Registrar.RegisterWindow`。桌面端需有支援全域選單的元件
    （如 KDE 的「全域選單」小工具，或 GNOME 的 AppMenu 擴充套件）。
  - **純 Wayland**：僅支援 KDE Plasma（透過其 `org_kde_kwin_appmenu` 協定，需在面板加入「Global Menu」小工具）。
    其他 compositor 沒有註冊方式，請使用視窗內選單列。
  - 尚未在 GNOME / KDE 實機驗證；沒有全域選單的桌面（如 Hyprland）不受影響，
    仍使用視窗內選單列與系統匣圖示。
- **系統匣圖示**：Windows 通知區域圖示（`Shell_NotifyIconW`，右鍵開選單、左鍵／雙擊還原並聚焦主視窗）、macOS 選單列圖示（`NSStatusItem`）與 Linux StatusNotifierItem（KSNI，不需要 GTK），選單含顯示視窗 / 熱清單 / 搜尋 / 設定 / 結束。可於「設定 → 一般 → 介面配置」即時切換「顯示選單列」與「顯示系統匣圖示」。

### 擬物化外觀、繁體中文 i18n 與七大分頁設定（Alt+O / Cmd,+）
- **3D 擬物化風格（iOS 5 風格）**：支援淺色／深色／跟隨系統外觀、四種工具列圖示風格與十六種 App Icon 樣式（高解析去背內嵌 PNG 搭配 CPU SDF 光柵器備援；預設為活頁資料夾 TabsRust）、金屬漸層工具列／表頭／對話框標題條與光澤按鈕。
- **七大分頁 macOS 風格設定畫面**：
  1. **General**：啟動還原、預設路徑、指令歷史上限、介面元件開關，以及**上方工具列與底部按鈕自訂**。
  2. **Display**：介面語言（English / 繁體中文）、字型家族／大小／**粗體／斜體**、排序規則、大小／日期格式、列高密度、**自訂欄位（顯示／順序／寬度）**、**各面板檢視模式與分割比例**。
  3. **Appearance**：深淺色模式、各自獨立配色、斑馬紋、圖示風格、App Icon 與**依檔名遮罩設定的檔名顏色**。
  4. **Operation**：刪除與衝突預設策略、確認開關、單擊開啟、慢點兩下就地改名、右鍵選取模式、複製後驗證。
  5. **Tools & Viewer**：內建或自訂外部編輯器、**自訂工具列按鈕**、**預設終端機（列出已安裝的終端機，或自訂命令列；工具列「終端機」鈕與 `Alt+T` 使用）**、檢視器與 Quick View 偏好。
  6. **Archives**：開啟封存行為、預設打包格式、預設壓縮、解壓建子資料夾、外部 `rar`/`unrar` 路徑與即時偵測狀態。
  7. **Shortcuts**：Total Commander / macOS 雙快速鍵配置方案與可搜尋自訂編輯器。
- **打包與安裝**：macOS 提供 `scripts/package_macos.sh` 與 `scripts/install_macos.sh`（`.app`）；Linux 提供 `scripts/install_linux.sh`。

## 建置與執行

macOS：

```bash
cargo test --offline
cargo run --release -- ~/Desktop ~/Downloads
# 打包或安裝至 /Applications/RSCommander.app：
./scripts/package_macos.sh
./scripts/install_macos.sh
```

Linux：

```bash
cargo run --release -- ~/Downloads ~/Documents
# 安裝執行檔、桌面啟動項目與圖示（--user 安裝至 ~/.local）：
./scripts/install_linux.sh --user
```

Windows（需 Rust 1.98+、edition 2024、MSVC Build Tools）：

```powershell
cargo test --offline
cargo build --release --offline
.\target\release\rscommander.exe
# 指定起始路徑或參數：
.\target\release\rscommander.exe /L=D:\Work /R=D:\Data
```

> 圖形後端使用 `wgpu`。主要第三方套件：`eframe` / `egui_extras`、`egui_commonmark`、`html5ever`、`fermaid` / `resvg`、`zip`、`flate2`、`sevenz-rust2`、`zstd`、`tar`、`bzip2`、`lzma-rust2`、`regex`、`syntect`、`suppaftp`、`russh` / `russh-sftp`、`webpki-roots`、`image`、`encoding_rs`、`chardetng`、`unicode-normalization`、`sha2`、`md-5`；測試使用 `egui_kittest`。

## 常用快捷鍵（Total Commander 方案；macOS 預設另附 `Cmd` 鍵，可於設定切換）

| 按鍵 | 功能 |
| --- | --- |
| `Tab` | 切換作用中面板 |
| `Enter` | 開啟資料夾 / 瀏覽封存檔 / 系統預設程式開啟檔案 |
| `Backspace` | 回到上層資料夾 / 離開封存或搜尋清單 |
| `Alt+Left` / `Alt+Right` | 目錄歷史上一頁 / 下一頁（macOS：`Cmd+[` / `Cmd+]`） |
| `Alt+F1` / `Alt+F2` | 左 / 右面板磁碟選擇（macOS：`Cmd+1` / `Cmd+2`） |
| `Ctrl+D`（macOS：`Cmd+B`） | 開啟目錄熱清單（Directory Hotlist） |
| `Ctrl+F1` / `Ctrl+F2` / `Ctrl+Shift+F1` | 切換面板檢視模式：Brief / Full / Thumbnails |
| `Ctrl+F3` / `F4` / `F5` / `F6` | 依 Name / Ext / Date / Size 排序 |
| `Insert` / `Space` / `Ctrl(Cmd)+Click` | 選取項目 / 非連續多選 |
| `+` / `-` / `Alt+Plus` / `Alt+Minus` | 依遮罩或同副檔名選取 / 取消選取 |
| `Ctrl+A` / `Ctrl+Minus` | 全選 / 全不選 |
| `Ctrl+S` | 快速篩選 |
| `F2` / `Ctrl+R` | 重新整理 |
| `F3` / `Ctrl+Y` | 開啟獨立 Lister 檢視視窗 / 切換 Quick View |
| `Ctrl+Shift+Y` | 在獨立視窗開啟 Quick View（開啟時按 `Ctrl+Y` 關閉） |
| `F4` / `Shift+F4` | 編輯檔案（內建或外部編輯器）/ 新建文字檔 |
| `F5` / `Shift+F5` / `Alt+F5` | 複製或解壓 / 同目錄複製改名 / 多格式打包封存 |
| `F6` / `Shift+F6` | 移動或改名 / 同目錄改名（另支援慢點兩下就地改名） |
| `F7` / `Shift+F7` | 新建資料夾（目前面板 / 另一面板） |
| `F8` / `Delete` / `Shift+F8` | 移至垃圾桶／回收筒 / 永久刪除 |
| `Ctrl+M` | 多重改名工具 |
| `Ctrl+F`（macOS：`Cmd+K`） / `Ctrl+Shift+F`（macOS：`Cmd+Shift+K`） | 遠端連線（FTP / FTPS / SFTP / SMB） / 中斷遠端連線 |
| `Ctrl+Shift+B`（macOS：`Cmd+Shift+B`） | 背景作業佇列（Background Transfer Manager） |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 複製 / 剪下 / 貼上檔案 |
| `Alt+F7` | Find Files 進階搜尋（含 Feed to listbox） |
| `Alt+C` / `Alt+S` | Compare by content / Synchronize directories |
| `Shift+F2` / `Ctrl+Shift+F2` | Compare file lists / Mark newer, hide same |
| `Alt+Shift+F2` | Compare file lists（含子資料夾） |
| `Alt+Shift+C` | 列出差異（差異清單） |
| `Ctrl+Shift+H` / `Alt+Shift+H` | 建立 / 驗證 SHA-256 或 MD5 校驗檔 |
| `Ctrl+Shift+S` / `Alt+Shift+S` | 分割檔案 / 合併分片（`.001`/`.crc`） |
| `Alt+Shift+F9` | 測試封存檔 |
| `Alt+Shift+M` / `Alt+Shift+R` | 儲存 / 還原選取 |
| `Alt+O`（macOS：`Cmd+,`） | 開啟設定畫面 |
| `Alt+Enter` / `Ctrl+L` / `Alt+F8` / `F1` | 屬性 / 計算大小 / 命令歷史 / 說明 |

## 測試

```bash
cargo fmt --check
cargo test --offline
cargo clippy --all-targets --offline -- -D warnings
```

測試在 Linux、Windows 與 macOS 上**全數通過**，涵蓋核心演算法（列舉、排序、檔案操作、背景作業佇列、遠端連線、多重改名、ZIP/7z/tar 系列/RAR 封存、雜湊校驗、分割合併、搜尋、比較、同步、字型解析、設定檔 round-trip、繁中 i18n 完整度、快速鍵方案、圖示與擬物化元件）與無頭 `egui_kittest` UI 端對端流程測試。

## 專案結構

```
src/
  lib.rs            函式庫入口
  main.rs           eframe 進入點與命令列參數
  app.rs            egui 雙面板 UI、檢視模式與縮圖快取、對話框、背景工作、目錄熱清單、就地改名
  panel.rs          分頁與面板狀態（封存瀏覽、歷史、捲動／游標記憶、比較與搜尋結果清單）
  lister.rs         獨立 Lister／Quick View 多視窗（文字搜尋、Hex、圖片縮圖與 Markdown 預覽）
  editor/           內建編輯器（`--edit`）與比對視窗（`--compare`）：文字緩衝區、檔案讀寫、語法上色、搜尋取代
  docview/          PDF、試算表、Word／PowerPoint 文件預覽（背景載入）
  transfer_queue.rs 背景作業佇列（FIFO、暫停／恢復、調序、取消、重試、歷史紀錄）
  viewer.rs         檔案安全讀取、行索引、Unicode 安全搜尋與 Hex 載入
  htmlview.rs       HTML 轉成 Markdown 供閱讀檢視
  mdview.rs         Markdown 渲染與 Mermaid 圖表點陣化
  settings_ui.rs    macOS 風格七大分頁設定介面與 AppPrefs
  context_menu.rs   檔案列、路徑列、分頁列與空白區域右鍵選單
  keymap.rs         Command 列舉、Total Commander / macOS 快速鍵配置方案與覆寫
  menu.rs           統一選單樹（六個頂層選單、涵蓋全部 94 個指令）與系統匣精簡選單
  menubar.rs        視窗內選單列（egui MenuBar；Linux / Windows）
  menu_macos.rs     macOS 原生選單列（muda NSMenu，含 ⌘Q 結束與 ⌘, 設定）
  menu_dbus.rs      Linux 全域選單匯出（dbusmenu + org.gtk.Menus / org.gtk.Actions）與 AppMenu 註冊
  menu_x11.rs       X11 視窗 ID 與全域選單視窗屬性（KDE / GTK）
  tray.rs           系統匣圖示（Windows NotifyIcon / macOS NSStatusItem / Linux KSNI）
  icons.rs          高解析內嵌 PNG 圖示主題、App Icon 與 CPU SDF 光柵器
  skin.rs           iOS 5 擬物化外觀（漸層工具列、光澤按鈕、對話框標題條、深淺色配色）
  i18n/             tr! 巨集與繁體中文譯表（含完整度測試）
  core/
    entry.rs        檔案項目模型與屬性常數
    listing.rs      目錄列舉、自然排序與篩選
    wildcard.rs     萬用字元遮罩比對
    format.rs       大小 / 日期 / 屬性格式化
    remote.rs       FTP / FTPS / SFTP / SMB 遠端連線（瀏覽、建立、改名、遞迴刪除、串流上傳／下載、記憶體憑證）
    smb_native.rs   `smb://` 網址解析與系統原生 SMB 掛載整合（無原生支援時退回純 Rust `smb2`）
    ops.rs          背景複製、移動、刪除、回收筒、建目錄／檔案（受控進度／取消）
    rename.rs       多重改名規則與兩階段執行
    archive.rs      統一封存入口與 ZIP 實作（編碼偵測、NFC 正規化、zip-slip 防護）
    archive_ext.rs  7z（sevenz-rust2）、tar 系列與單檔壓縮、外部 RAR 後端
    rar_builtin.rs  內建 RAR 讀取後端（unrar-rs）
    checksum.rs     SHA-256 / MD5 建立與驗證
    split.rs        檔案分割與合併（.001/.crc + CRC-32）
    search.rs       遞迴檔名／內容／進階條件搜尋
    duplicates.rs   找出內容相同的檔案
    clipboard_linux.rs  Linux 檔案剪貼簿（Wayland / X11）
    compare.rs      Compare by content 與 Compare file lists
    sync.rs         目錄同步掃描與執行
    wincmd.rs       匯入 `wincmd.ini` 目錄熱清單
    platform.rs     Windows Win32 FFI 與 Unix / macOS 平台層
    config.rs       rscommander.ini 解析與序列化
    fonts.rs        系統字型掃描與 sfnt name 表解析（Regular / Bold / Italic / Bold Italic）
```

## 已知限制

- 背景作業佇列為循序執行，不會同時並行多個作業。
- 遠端連線：SFTP 以 `~/.ssh/known_hosts` 核對主機金鑰，首次連線須確認指紋，金鑰變更時拒絕連線（不支援主機憑證與萬用字元項目）；純 FTP 不加密傳輸。
- 移到回收筒／垃圾桶：Windows 透過 `IFileOperation` 支援單一大型資料夾內細部進度、暫停與即時取消；macOS / Linux 以頂層項目為單位取消，其他磁碟區的項目會移到該磁碟區自己的垃圾桶，磁碟區不支援時回報錯誤。macOS 的檔案剪貼簿透過 `osascript` 運作。Linux 的剪貼簿內容由本程式即時提供，結束程式後就無法再貼上（除非桌面有剪貼簿管理員）。
- 封存內瀏覽為唯讀（不支援直接刪除／改名／新增，須先解壓）；RAR 壓縮與加密依賴外部 `rar` 程式。
- Quick View / Lister 圖片支援 PNG / JPEG / GIF（首幀）/ BMP / WebP / TIFF（首頁）/ ICO / SVG（不載入連結的外部檔案），不支援影片／音訊。文件預覽可輸入密碼開啟加密檔（密碼只存於記憶體），不支援舊版 `doc`/`ppt`，單檔上限 128 MiB（遠端 32 MiB）；Word 不重現分頁、頁首頁尾，試算表不顯示數字格式、合併儲存格與圖表。
- Find Files 不搜尋封存內部、不跟隨 symlink；內容的正則表達式逐行比對，無法跨行。
- 大型壓縮 tar 沒有索引，檢視（F3）其中的檔案時須從頭解碼；解碼在背景進行，完成前顯示「正在載入預覽」。
- 複製後驗證時作業系統可能從快取讀回資料，無法保證偵測到所有磁碟寫入錯誤。
- Compare by content 的文字比對每個檔案上限 100 MB（更大的檔案改用二進位比對），封存檔內項目上限 64 MiB；二進位模式不能搜尋或編輯；Compare file lists 只看檔案大小與修改時間並略過 symlink，含子資料夾時標記整個資料夾，複製時請留意衝突清單；Synchronize directories 略過 symlink 並顯示略過數量，取消「移至資源回收筒／垃圾桶」選項時為永久刪除無 undo。
- HTML 檢視只供閱讀內容：不還原網頁外觀，不執行腳本，也不載入圖片等外部資源；Markdown 與 HTML 檢視的網頁與郵件連結會用系統預設程式開啟，相對路徑、頁內錨點與 `file:` 等連結不支援。需要完整畫面時，在 F3 檢視器按「用瀏覽器開啟」。
- 內建編輯器沒有另存新檔與自動換行，搜尋無法跨行，檔案上限 100 MB；超過 2 KB 的長行不上色。目前只在 macOS 實際操作過。
- 尚未實作：`wincmd.ini` 其他設定匯入（目前只支援目錄熱清單）。不支援 WLX / WCX / WFX / WDX 外掛與原生 Shell 圖示。

## 授權與貢獻

- 授權：[MIT License](LICENSE)。內建 RAR 功能使用的 `unrar-rs` 另附 unRAR 授權限制，見 [licenses/unrar-rs.txt](licenses/unrar-rs.txt)。
- 貢獻：專案尚在早期階段，暫不接受外部 Pull Request（僅協作者可建立）；待專案成熟後再開放。歡迎透過 Issues 回報問題。
