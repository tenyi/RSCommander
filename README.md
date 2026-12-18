# RSCommander

以 **Rust** 重製 Total Commander 的雙面板檔案管理器（clean-room 實作）。本儲存庫只包含自行編寫的原始碼與文件，**不包含** Total Commander 的二進位、圖示、語言檔或說明檔內容；對原版的分析依據與證據編號見 [`docs/reverse-engineering.md`](docs/reverse-engineering.md)。

> 分析對象：`D:\Desktop\TotalCMD\TOTALCMD64.EXE`（Total Commander 11.58.1 x64，SHA-256 `570f455917d991d32329005e259653fb4817716f137297ed82389ec920352f99`）

## 目前狀態：MVP 0.12（Windows / macOS 可編譯、可啟動、113 個測試通過）

### 核心瀏覽（Phase 1）
- **雙面板**：左 / 右面板、可拖曳分隔線、作用中面板高亮、`Tab` 切換。
- **目錄瀏覽**：磁碟按鈕、路徑輸入（Enter 前往、Esc 還原）、上層 / 上一頁 / 下一頁歷史、`..` 項目、重新整理（F2 / Ctrl+R）。
- **檔案列表**：Name / Ext / Size / Date / Attr 欄位、點欄位標題排序、資料夾優先、隱藏檔開關、虛擬化表格。
- **每個目錄記憶**：離開資料夾時記住游標項目名稱與選取集合，返回時自動還原。
- **選取**：`Insert` / `Space`、`Ctrl+A`、`Ctrl+Plus` / `Ctrl+Minus`、`+` / `-` 依遮罩、`Alt+Plus` / `Alt+Minus` 同副檔名、工具列 Invert / None。
- **快速搜尋 / 快速篩選**：直接輸入前綴跳轉（1.4 秒 timeout）；`Ctrl+S` 以遮罩只顯示符合檔案（資料夾保持可見）。
- **分頁**：`Ctrl+T`、`Ctrl+Shift+T`（背景）、`Ctrl+W`、`Ctrl+Tab` / `Ctrl+Shift+Tab`、`Ctrl+Up`（以新分頁開啟游標下資料夾）。

### 背景檔案操作（Phase 2）
- **背景執行緒 + 進度視窗 + 取消**：複製、移動、刪除（含移到回收筒 / 垃圾桶）、ZIP 解壓 / 壓縮都在工作執行緒執行；顯示階段、目前項目、items / bytes 進度條、已耗時與 **Cancel**。
- **F5 複製 / 解壓**：目標可編輯；衝突清單每個項目一個核取方塊，可個別取消勾選要覆寫的項目，再按 **Apply choices**；另有 **Overwrite all / Skip all / Cancel**。
- **Shift+F5 同目錄複製改名**：單選檔案或資料夾時，對話框的目標欄位變為可編輯的「新名稱」（預設 `<原名> - Copy`，例如 `report.txt` → `report - Copy.txt`），複製到來源所在資料夾，沿用 F5 的背景工作與衝突清單（已存在時可逐項核取 / Overwrite all / Skip all）。會拒絕空白、非法字元、與來源相同（不分大小寫）等名稱；多選時沿用一般 Copy 對話框，目標欄位為資料夾（預設同目錄，需改到其他資料夾）；封存內不支援。
- **F6 移動 / 改名**：單項可編輯完整目標路徑；多選移到目標資料夾（相同衝突處理）；跨磁碟 fallback 複製後刪除；`Shift+F6` 同目錄改名（含大小寫變更）。
- **F7 / Shift+F7** 新資料夾；**Shift+F4** 新建文字檔並以 Notepad 開啟。
- **F8 / Delete** 移到回收筒 / 垃圾桶（背景、逐項移動、可取消、有 items / bytes 進度；取消時已移走的項目保留在回收筒）；`Shift+F8` 永久刪除（背景、可取消、有進度）。
- 名稱與路徑防護：非法 Windows 名稱、重名、把資料夾複製 / 移動到自身或子樹、來源與目標相同。

### 多重改名工具（Ctrl+M）
- Pattern tokens：`[N]` 原檔名、`[E]` 副檔名、`[C]` 計數器（起始值 / 位數）；Search / Replace、Prefix / Suffix、Case（Keep / lowercase / UPPERCASE）。
- 即時預覽與驗證；兩階段暫存改名支援 A↔B 交換與大小寫變更。

### 檔案剪貼簿（Ctrl+C / Ctrl+X / Ctrl+V）
- `CF_HDROP` + `Preferred DropEffect` 寫入 Windows 系統剪貼簿，另保存內部剪貼簿狀態；支援檔案總管基本互通。
- 剪下貼上使用 Move 流程，成功後清除剪貼簿；外部 `CF_HDROP` 可讀入。

### ZIP 封存（Phase 3 第一部分）
- **瀏覽**：在檔案列表按 `Enter` 開啟 `.zip`（或以 ZIP magic 識別）進入封存瀏覽；可進入子資料夾、`..` / Backspace 返回；路徑顯示為 `C:\path\archive.zip\inner\dir`；分頁、排序、filter、選取、快速搜尋皆可使用。
- **檢視**：F3 / Enter 直接讀取封存內項目到內建檢視器（文字 / UTF-16 / hex）。
- **解壓（F5）**：從封存面板按 F5 開啟 Extract 對話框；選取資料夾會展開其下所有項目；支援衝突逐項核取 / 全部覆寫 / 全部略過；背景執行、進度、取消；取消時移除未完成檔案；會拒絕 / 跳過 `..`、絕對路徑、磁碟代號等 zip-slip 不安全名稱。
- **壓縮（Alt+F5 / Pack ZIP）**：把選取檔案 / 資料夾打包成 ZIP；可選 Deflate 或 Store（不壓縮）；遞迴包含空資料夾；檢查不可把封存建在要打包的資料夾內或等於來源檔；背景執行、進度、取消；取消時移除部分 ZIP。
- **唯讀限制**：封存內目前不支援刪除、改名、移動、新建、編輯、多重改名、複製到剪貼簿；需先解壓。只支援 ZIP 的 Stored / Deflate，加密或其他格式（7z / RAR / zstd 等）尚未支援。

### Quick View（Ctrl+Q）
- 在**另一面板**顯示目前游標項目的預覽；再按 `Ctrl+Q`、`Esc`、`Close` 按鈕或 `Tab` 關閉。
- 文字 / UTF-16 / 二進位 hex 預覽（與 F3 檢視器相同解碼邏輯）；圖片預覽支援 PNG / JPEG / GIF / BMP / WebP（檔案 ≤ 24 MB、尺寸 ≤ 8192×8192，自動縮放到面板大小）。
- 資料夾顯示路徑資訊；`.zip` 檔案顯示封存根目錄摘要；封存內項目也可預覽（讀取封存 entry）。
- 游標移動或更換目錄時自動更新（以 kind / name / size / mtime / zip mtime 作為快取鍵）。

### Find Files（Alt+F7）
- 搜尋唯讀檔案系統目錄：root 路徑、檔名遮罩（`;` 多遮罩）、可選「包含文字」、Case sensitive、Include subfolders。
- 背景執行緒搜尋，進度顯示已掃描資料夾 / 檔案 / 符合數與目前資料夾；可 **Cancel search**（保留部分結果）；最多 5000 筆結果。
- 內容搜尋：每個檔案最多掃描 8 MB，回報首次符合的行號與該行預覽；不跟隨 symlink。
- 結果清單可選取；雙擊或 **Go to folder** 會把作用中面板切到結果所在資料夾並把游標放在該檔案；**View** 以內建檢視器開啟結果。

### Compare by content（Alt+C）
- 比較兩個檔案；檔案配對依 Total Commander 規則決定（以作用中面板為「來源」，依面板顯示順序取「前兩個 / 第一個」）：
  1. 來源面板選取兩個以上檔案 → 比較**前兩個被選取的檔案**（第一個顯示在左欄、第二個在右欄）。
  2. 來源面板只選取一個檔案 → 與另一側面板**第一個被選取的檔案**比較（名稱可不同）。
  3. 來源面板只選取一個檔案、另一側沒有選取 → 與另一側**同名**檔案比較（不分大小寫）。
  4. 來源面板完全沒有選取 → 游標上的檔案與另一側**同名**檔案比較。
- 先檢查位元組是否完全相同；不同時，文字檔（UTF-8 / UTF-8 BOM / UTF-16 LE/BE，<= 4 MiB）提供**並排逐行 diff**（行號、變更 / 僅左 / 僅右標示），可 **Previous difference / Next difference** 循環跳轉並自動捲動。
- 只差換行符號（CRLF / LF）或 BOM 時標示「文字內容相同，僅編碼或換行不同」。
- 二進位檔顯示大小與首個不同位元組的 offset（十進位 + hex）；超過 4 MiB 的檔案只做位元組相等比較並提示過大無法逐行 diff。
- 僅支援兩個檔案系統檔案；封存 / 資料夾會提示無法比較；一次只顯示一組配對。

### Synchronize directories（Alt+S）
- 掃描左右面板目前資料夾（可選 Include subdirectories、Compare file contents）；背景執行緒掃描、顯示進度、可取消；不允許同一資料夾或父子資料夾互相同步。
- 檔案分類：Left only / Right only / Different / 相同（不列出相同檔）；預設以大小 + 修改時間（2 秒容許誤差）判斷，勾選 Compare file contents 時改以位元組內容比較。
- 每個差異項目提供可循環切換的 Action：`Skip`、`To right`、`To left`、`Delete left`、`Delete right`（依 Left only / Right only / Different 提供允許的動作）；預設 Left only → 複製到右、Right only → 複製到左、Different → 由較新的一邊複製到舊的一邊（時間相同時 Skip）。
- **Synchronize** 按鈕把非 Skip 動作送入背景工作（進度視窗、可取消）：複製時自動建立子資料夾、覆寫既有檔案、保留來源權限與修改時間；刪除為永久刪除（不進回收桶）；完成後自動重新整理兩個面板。
- 限制：只同步檔案，空資料夾與 symlink 不處理；不支援封存內同步；沒有 undo / 預覽衝突清單（執行前可逐項檢查）。

### Compare file lists（Shift+F2 / Compare Lists 按鈕）
- 比較左右面板目前資料夾的檔案清單（非遞迴，檔名不分大小寫）；先重新整理兩邊面板，再以比較結果**取代**兩邊原有選取。
- 選取規則（依原版 `cm_CompareDirs` 說明）：只在單邊存在的檔案在該側選取；兩邊都有時選取修改時間較新的一側（差距 2 秒內視為相同）；時間相同但大小不同時兩邊都選取；大小與時間都相同則不選取。
- 結果摘要顯示在狀態列，例如 `Compare lists: marked N left, M right (X identical)`；之後可直接用 F5 複製被標記的檔案。
- 限制：只支援兩個檔案系統資料夾（封存不支援）；不比較子資料夾、資料夾名稱與 symlink；被面板 filter 隱藏的檔案不會出現在選取集合；不提供對話框差異清單。隱藏相同檔請用 Ctrl+Shift+F2（見下節）。

### Mark newer, hide same（Ctrl+Shift+F2 / Hide Same 按鈕）
- 與 Compare file lists 相同的比較與標記規則，另外把兩邊**相同的檔案隱藏**（檔名不分大小寫；資料夾保留），只留下差異檔，方便直接 F5 複製。
- 比較檢視中兩個面板的路徑列前顯示紅色 `Comparison:` 標籤；狀態列為 `Comparison: marked N left, M right, hid X identical (F2 to restore)`。
- **F2** 結束比較檢視並重新讀取兩個面板；在某個面板切換目錄只會結束該面板的比較檢視。比較檢視中執行複製等操作後的自動重新整理會保留隱藏狀態。

### 3D 擬物化圖示
- 檔案列表、磁碟機按鈕與視窗 / Dock 圖示改為 iOS 5 時代風格的 3D 寫實圖示（漸層、光澤、陰影、摺角）。
- 種類：上層目錄、資料夾、一般檔、文字、程式碼、圖片、音樂、影片、壓縮檔、PDF、文件、試算表、執行檔、磁碟機；符號連結加上左下角箭頭標記，隱藏檔半透明。
- 圖示全部由 `src/icons.rs` 的小型 CPU SDF 光柵器在啟動時畫出（64 px，GPU mipmap 縮小顯示），不依賴外部圖檔、也不複製任何既有產品圖示。

### 擬物化工具列（iOS 5 風格）
- 上方工具列：金屬拉絲漸層背景，大圖示（28 px）+ 浮雕文字的工具項目（Help / Settings / Filter / Select / Drives / Quick View / Find / Compare / Sync / Compare Lists / Hide Same），滑過時出現玻璃光暈、按下內凹；群組之間有立體分隔線。
- 下方功能鍵列：光澤按鈕（F2-F7 銀色、F8 Delete 紅色、Run 綠色），每個按鈕帶小圖示；選取 / 剪貼簿類按鈕只顯示圖示（滑過顯示說明與快捷鍵）。
- 面板：分頁為光澤按鈕（作用中為藍色）、Up / 上一頁 / 下一頁 / 磁碟按鈕同款；欄位標題為金屬漸層；游標列為玻璃藍高亮（文字轉白，已選取者為淡紅）。
- 對話框（MVP 0.11）：所有對話框的按鈕改為光澤按鈕（主要動作如 OK / Copy / Create / Search 為藍色、Delete 為紅色，其餘銀色、停用時半透明）；核取方塊為銀色光澤方塊，勾選後變藍色並帶白色勾號；文字框（含路徑列與命令列）加上內凹陰影與下緣反光；狀態列改為內凹淺灰長條、文字帶浮雕陰影。
- 實作在 `src/skin.rs`（以 mesh 畫多段垂直漸層的圓角矩形，再疊高光、描邊與文字陰影）；工具列圖示同樣由 `src/icons.rs` 程式繪製。按鈕的無障礙標籤保留完整名稱與快捷鍵（例如 `Compare (Alt+C)`）。

### macOS 支援
- 平台層（`core/platform.rs`）在 Unix 上提供：本地時間格式化 / 解析（`localtime_r` / `mktime`）、剩餘空間（`statvfs`）、磁碟區列表（`/` + `/Volumes/*`；Linux 為 `/media/$USER/*`、`/mnt/*`）、`open` 開檔、F4 以 `open -t` 開預設文字編輯器、F8 移到 `~/.Trash`（Linux 為 XDG Trash；跨磁碟區會回報錯誤而不刪除）、透過 `osascript`（JXA / NSPasteboard）與 Finder 互通的檔案剪貼簿。
- 點開頭的檔案與 Finder 隱藏旗標（`UF_HIDDEN`）視為隱藏檔；無寫入權限視為唯讀；symlink 顯示 `L` 屬性。
- 路徑比較在 Windows 與 macOS 不分大小寫，其他 Unix 區分大小寫；字型清單掃描 `/System/Library/Fonts`、`/Library/Fonts` 與 `~/Library/Fonts`。

### 設定畫面（Alt+O）
- 工具列 `Settings (Alt+O)` 按鈕或 `Alt+O` 開啟設定對話框，分為 **Display** 與 **Colors** 兩個分頁。
- **Display 分頁**：
  - **字型名稱**：下拉清單列出已安裝的字型（掃描 `%WINDIR%\Fonts` 與使用者字型目錄，解析 TrueType / OpenType 的 `name` 表取得家族名稱），也可直接輸入家族名稱；`(built-in)` 代表使用內建字型。
  - **字型大小**：數值欄（6–48 pt）與常用尺寸按鈕（8 / 10 / 12 / 14 / 16 / 18 / 20 / 24），下方有預覽列。
  - **Bold**：勾選後改用同一家族的粗體字重（由字型 `name` 表的子家族名稱尋找粗體變體）；找不到粗體字型檔時退回一般字重並提示 `No bold face installed for <name>; using the regular face.`。
- **Colors 分頁**：**Panel background**（面板背景）、**Text color**（一般文字）與 **Selection color**（選取高亮）三個調色盤；被選取的檔案仍以紅色標示。
- 變更會**即時套用**（live preview）；`OK` 寫入設定檔，`Cancel` 還原開啟對話框前的設定，`Restore defaults` 回到內建字型 + 13 pt + 非粗體 + 預設配色。
- 字型套用方式：使用者字型排在比例字型家族最前面，後面保留內建字型當後備（缺字仍能顯示）；等寬字型維持內建家族。找不到字型檔時顯示 `Font not found: <name>` 且不套用。
- 設定會存進 `rscommander.ini`（`font_family` / `font_size` / `font_bold` / `panel_bg` / `text_color` / `selection_color`），下次啟動自動套用；字型已被移除時退回內建字型並在狀態列說明。

### 檢視 / 編輯 / 其他
- **F3** 內建檢視器（UTF-8 / UTF-16 BOM、二進位 hex，上限 2 MiB / 64 KiB hex）；**F4** 文字編輯器（Windows Notepad / macOS 預設文字編輯器）；**Alt+Enter** 屬性。
- **Ctrl+L** 計算選取項目總大小（封存內以 entry 統計）；**Alt+F1 / F2** 磁碟選擇；**F1** 說明；**Ctrl+U** 交換面板目前分頁；**Ctrl+Shift+U** 交換整個面板；**Ctrl+P** 複製目前路徑到命令列。
- **命令列**：`cd` / `md` / `rd` 內建，其他命令以目前面板目錄為工作目錄透過 `cmd /C start`（Windows）或 `sh -c`（macOS / Unix）啟動；**Alt+F8** 或 **History** 按鈕開啟命令歷史。
- **設定持久化**：可攜式 `rscommander.ini`（執行檔同層；不可寫時 fallback 到 `%APPDATA%\RSCommander\`、macOS `~/Library/Application Support/RSCommander/`），儲存分頁、路徑、排序、filter、隱藏檔 / 資料夾優先、視窗大小、命令歷史與顯示設定（字型名稱 / 大小 / 粗體 / 面板背景 / 文字色 / 選取色）。
- **CJK 字型**：`eframe` 的 `system_fonts` 自動挑選中文字型。

## 建置與執行

macOS：

```bash
cargo test
cargo run --release -- ~/Desktop ~/Downloads
```

Windows 需求：Windows 10/11 x64、Rust 1.95 以上（`eframe 0.37` 使用 edition 2024）、MSVC Build Tools。第一次建置需要網路下載 Cargo 套件（`Cargo.lock` 已鎖定）。

```powershell
cargo test
cargo build --release
.\target\release\rscommander.exe
# 指定起始路徑：
.\target\release\rscommander.exe D:\Git\RSCommander D:\Desktop\TotalCMD
# 也支援 TC 風格的 /L= /R= 參數（建議在 PowerShell / cmd 傳入）：
.\target\release\rscommander.exe /L=D:\Work /R=D:\Data
```

> 圖形後端使用 `wgpu`（Windows 上走 DirectX 12 / Vulkan）。`glow`（OpenGL）在本機測試環境出現 `egui_glow requires opengl 2.0+`，因此改用 `wgpu`。
>
> 主要第三方套件：`eframe` / `egui` / `egui_extras`、`zip`（Stored + Deflate，純 Rust）、`flate2`、`image`（PNG/JPEG/GIF/BMP/WebP 解碼）。`egui_kittest` 為 dev-dependency，用於無頭 UI 流程測試。

若在 Git Bash 內建置時遇到 `link.exe` 找到 Git 的 `/usr/bin/link.exe` 而連結失敗，請把 MSVC 的 `link.exe` 目錄放到 `PATH` 最前面，或改用「x64 Native Tools Command Prompt for VS」。

## 快捷鍵

| 按鍵 | 功能 |
| --- | --- |
| `Tab` | 切換作用中面板（Quick View 開啟時先關閉 Quick View） |
| `Enter` | 開啟資料夾 / 開啟 ZIP 封存 / 以系統預設程式開啟檔案（封存內檔案以內建檢視器開啟） |
| `Backspace` | 回到上層資料夾 / 封存上層 / 離開封存到 zip 所在資料夾 |
| `Alt+Left` / `Alt+Right` | 上一頁 / 下一頁目錄歷史（含封存路徑） |
| `Alt+F1` / `Alt+F2` | 左 / 右面板磁碟選擇 |
| `Insert` / `Space` | 選取游標所在項目並下移 |
| `+` / `-` | 依遮罩選取 / 取消選取 |
| `Ctrl+A` / `Ctrl+Plus` / `Ctrl+Minus` | 全選 / 全選 / 全不選 |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 複製 / 剪下 / 貼上檔案（僅檔案系統面板） |
| `Ctrl+M` | 多重改名工具 |
| `Ctrl+Q` | Quick View：在另一面板預覽游標項目（再按關閉） |
| `Ctrl+S` | 快速篩選對話框 |
| `Esc` | 清除快速搜尋、篩選、關閉 Quick View，或清除狀態列 |
| `F2` / `Ctrl+R` | 重新整理 |
| `F3` | 檢視檔案（封存內項目可讀取） |
| `F4` / `Shift+F4` | Notepad 編輯 / 新建文字檔後編輯（封存內不支援編輯） |
| `F5` | 複製到另一面板 / 從封存解壓選取項目（背景、進度、可取消） |
| `Shift+F5` | 同目錄複製改名（單選輸入新名稱；多選目標為資料夾） |
| `Alt+F5` | 把選取檔案 / 資料夾打包為 ZIP（背景、進度、可取消） |
| `F6` / `Shift+F6` | 移動 / 改名 / 同目錄改名（封存內不支援） |
| `F7` / `Shift+F7` | 新資料夾（目前面板 / 另一面板；封存內不支援） |
| `Alt+F7` | Find Files 搜尋（名稱遮罩 / 內容文字） |
| `Alt+C` | Compare by content 比較兩個檔案（選取檔 / 游標 vs 目標選取或同名；並排文字 diff / 二進位摘要） |
| `Alt+S` | Synchronize directories 同步左右資料夾（背景掃描與執行） |
| `Alt+O` | 設定畫面（Display：字型名稱 / 大小 / 粗體；Colors：面板配色） |
| `Shift+F2` | Compare file lists：標記只在單邊、較新或同時間大小不同的檔案 |
| `F8` / `Delete` / `Shift+F8` | 刪除（回收筒 / 永久刪除，背景、可取消；封存內不支援） |
| `Ctrl+F3` / `F4` / `F5` / `F6` | 依 Name / Ext / Date / Size 排序 |
| `Ctrl+T` / `Ctrl+Shift+T` / `Ctrl+W` | 新分頁 / 背景新分頁 / 關閉分頁 |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | 下一個 / 上一個分頁 |
| `Ctrl+Up` | 以新分頁開啟游標下的資料夾（或封存內目錄） |
| `Ctrl+U` / `Ctrl+Shift+U` | 交換面板目前分頁 / 交換整個面板 |
| `Alt+Enter` | 顯示項目屬性 |
| `Ctrl+L` | 計算選取項目總大小 |
| `Alt+Plus` / `Alt+Minus` | 選取 / 取消選取同副檔名檔案 |
| `Alt+F8` | 命令歷史 |
| `F1` | 顯示說明 |

## 測試

```powershell
cargo test
```

目前 **80 個測試**（macOS 與 Windows 皆可跑；測試暫存目錄會先 canonicalize，避免 macOS `/var` -> `/private/var` 的差異）：

- 核心：wildcard、目錄列表 / 排序 / 篩選、複製 / 衝突策略 / 遞迴目錄、單檔改名複製（validate / 衝突 / 資料夾改名 / 非法與同名拒絕）、受控進度與取消、移動 / 改名 / 多項移動、刪除 / 唯讀清除、建檔建目錄、設定檔 round-trip（含字型、粗體與配色設定）、多重改名規則 / 兩階段交換、**系統字型列舉與 TrueType `name` 表解析（家族名稱與粗體子家族）**。
- ZIP：pack（Stored / Deflate）、列表（隱含目錄 / 空目錄 / 時間）、讀取 entry / 截斷、選取目錄展開、衝突、進度、取消移除部分 ZIP / 部分目的檔、zip-slip 不安全名稱、禁止在來源資料夾內建封存。
- 搜尋：遮罩遞迴、內容比對大小寫 / 行號 / 預覽、進度、取消、結果數上限、不存在的 root。
- 面板：導覽歷史、選取 / 遮罩 / quick search、排序 / filter、每目錄游標與選取記憶、ZIP 封存瀏覽 / 歷史 / 記憶 / filter / 排序。
- 比較：文字 diff（相同 / 變更 / 僅左 / 僅右、UTF-16、換行格式差異）、二進位 offset、>4 MiB 檔案分類；Compare file lists 清單分類（只在單邊 / 左或右較新 / 同時間大小不同 / 大小寫 / 2 秒容忍 / 忽略資料夾）；Compare by content 選取配對（同側多選取前兩個、單選對目標第一個選取檔、同名 fallback、游標與錯誤訊息）。
- 同步：目錄掃描（子資料夾、內容模式、相同檔案統計、取消）、動作建議 / 循環、執行複製 / 刪除 / 保留 mtime、進度、取消、根目錄驗證。
- 檢視器、命令列參數解析、相對 / 引號路徑解析。
- 平台：路徑比較 / 包含關係、本地時間 round-trip、剩餘空間與磁碟列表、Unix 隱藏 / 唯讀屬性；圖示：副檔名對應與每個圖示 / App 圖示都能畫出；外觀：漸層取色與漸層網格範圍。
- **無頭 UI 測試（`egui_kittest`）**：F5 背景複製、Shift+F5 同目錄複製改名（預設新名稱 / 自訂新名稱 / 同名與非法字元驗證 / 衝突覆寫 / 多選資料夾模式）、F6 多選移動、衝突逐項跳過、Ctrl+M 改名、Ctrl+V 剪下貼上移動與剪貼簿清除、ZIP 瀏覽 / 解壓 / Alt+F5 打包、Quick View 文字與圖片預覽 / 切換、Find Files 內容搜尋 / Go to folder、Compare 文字 diff / Next difference / Close、Compare 同側多選取前兩個、Compare 單選對目標第一個選取檔、Sync Dirs 背景掃描 / 同步執行 / Delete left、Compare file lists 的 Shift+F2 標記與 F5 複製標記檔、Mark newer hide same（Ctrl+Shift+F2 隱藏相同檔、F2 恢復、切換目錄結束比較檢視）、**設定畫面（Alt+O 開啟、字型錯誤提示、字型名稱 / 大小 / 粗體寫入設定檔、Colors 分頁配色寫入設定檔）**。

## 專案結構

```
src/
  lib.rs            函式庫入口
  main.rs           eframe 進入點與命令列參數
  app.rs            egui 雙面板 UI、對話框、快捷鍵、背景工作、剪貼簿、Quick View、Finder
  panel.rs          單一分頁 / 面板狀態（含 ZIP 封存瀏覽、歷史、每目錄記憶與 compare_side）
  viewer.rs         F3 / Quick View 文字與 hex 內容載入
  core/
    mod.rs          匯出
    entry.rs        檔案項目模型與屬性常數
    listing.rs      目錄列舉、排序、篩選
    wildcard.rs     Windows 風格遮罩比對
    format.rs       大小 / 日期 / 屬性格式化
    ops.rs          複製、移動、刪除、回收筒、建目錄 / 檔案（受控進度 / 取消）
    rename.rs       多重改名規則、預覽計畫、兩階段執行
    archive.rs      ZIP 瀏覽、entry 讀取、解壓 / 壓縮（進度 / 取消 / zip-slip 防護）
    search.rs       遞迴檔名 / 內容搜尋（進度 / 取消）
    compare.rs      檔案位元組比較、文字 LCS 逐行 diff、二進位 / 大檔摘要、Compare file lists 清單比較、Compare by content 選取配對
    sync.rs         目錄同步掃描、動作建議 / 循環、複製 / 刪除執行（進度 / 取消）
    platform.rs     Win32 FFI（磁碟、剩餘空間、ShellExecute、SHFileOperation、
                    本地時間、剪貼簿 CF_HDROP、路徑比較）
    config.rs       rscommander.ini 解析與儲存
    fonts.rs        系統字型列舉 + TrueType / OpenType `name` 表解析（家族名稱）
docs/
  reverse-engineering.md   原版分析證據、觀察 / 推論 / 未知
  architecture.md          設計決策與路線圖
  features.md              Total Commander 功能面與目前覆蓋狀態
```

## 已知限制

- 背景工作一次只能有一個；關閉視窗時若工作仍在進行會被中斷（未做離開前確認）。
- 移到回收筒 / 垃圾桶以頂層項目為單位：取消只在項目之間生效（單一大型資料夾移動中無法中斷），進度在每個頂層項目完成後才前進；Windows 每個項目各呼叫一次 `SHFileOperationW`，大量項目時比一次批次略慢。
- `Shift+F5` 同目錄複製改名只支援單選改名（多選時仍為目標資料夾模式，需改到其他資料夾）；不支援封存內使用，也不提供 `Rename each file separately` 或萬用字元目標名稱；`F6` 多選移動需目標資料夾。
- 每個目錄只記住游標項目與選取集合，尚未記住精確捲動位置。
- ZIP：僅支援 Stored / Deflate；不支援加密、ZIP64 以外的特殊格式、註解 / NTFS 權限保留；封存內為唯讀（不能刪除 / 改名 / 新增 / 編輯）；不支援巢狀封存直接進入；解壓不保留原始時間戳記（使用目前時間）。
- Quick View：圖片僅支援 PNG / JPEG / GIF / BMP / WebP，大小上限 24 MB、8192×8192；不支援影片 / 音訊 / PDF；不使用外掛。圖片以 `image` crate 解碼，GIF 只顯示第一幀。
- Find Files：只搜尋檔案系統（不搜尋封存內）；內容搜尋每檔上限 8 MB；最多 5000 筆結果；不跟隨 symlink；不支援正則表達式。
- Compare by content：只支援兩個檔案系統檔案；一次只顯示一組配對（同側多選取時只比較前兩個選取檔，其餘選取不影響）；文字逐行 diff 每檔上限 4 MiB，超過只檢查位元組是否相等；二進位檔只顯示首個差異 offset，不提供逐位元組或 hex 並排 diff；沒有「忽略空白 / 行尾」選項；不能比較封存內檔案。
- Synchronize directories：只同步檔案（空資料夾與 symlink 略過，非 UTF-8 檔名略過）；僅左右面板的檔案系統資料夾，不能同步封存；沒有 Compare file lists / 三方同步 / 規則篩選；刪除為永久刪除且無 undo；檔案時間比對容忍 2 秒差異；「Compare file contents」需讀取所有相同大小的檔案，較慢且無進度細項取消時只保留部分掃描結果。
- Compare file lists（Shift+F2）：只比較目前層級的一般檔案（非遞迴、不比較資料夾與 symlink、略過非 UTF-8 檔名）；受隱藏檔設定影響；被面板 filter 隱藏或因面板顯示範圍之外的檔案不會被選取；以 2 秒容忍判斷 mtime 相同；沒有差異對話框或遞迴比較。
- 設定畫面目前提供 Display（字型名稱 / 大小 / 粗體）與 Colors（面板背景 / 文字 / 選取色）兩分頁；原版的滑鼠、螢幕模式、按鈕列、自訂字型集（font set）等分頁尚未實作；不支援斜體或每個面板分別設定。
- 尚未實作：7z / RAR / zstd 等其他封存格式、FTP、目錄熱清單（`Ctrl+D`）、自訂欄位 / 檢視模式、WLX / WCX / WFX / WDX 外掛介面、`wincmd.ini` 相容匯入、Shell 圖示 / 縮圖、NTFS 權限與長路徑（>260 字元）。
- 符號連結 / junction 的進階操作與循環防護尚未完整。
- macOS：尚未提供 `.app` 打包與 `.icns`；檔案剪貼簿每次透過 `osascript` 存取（約 0.1 秒）且沒有「剪下」語意；移到垃圾桶不支援 Finder 的「放回原處」；F 鍵在 Mac 鍵盤上需搭配 fn（或在系統設定改為標準功能鍵）。
- 擬物化外觀尚未涵蓋：下拉選單（ComboBox）、數值欄（DragValue）、分頁切換標籤、捲軸、對話框視窗標題列，仍為 egui 預設樣式。

## 文件

- [`docs/reverse-engineering.md`](docs/reverse-engineering.md) — REA 證據帳本與原版功能盤點
- [`docs/architecture.md`](docs/architecture.md) — 架構、設計選擇、路線圖
- [`docs/features.md`](docs/features.md) — 594 個 `cm_*` 指令分類與目前覆蓋程度
