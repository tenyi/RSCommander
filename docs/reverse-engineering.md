# 原版 Total Commander 分析記錄（REA Evidence Ledger）

- 分析日期：2026-12-17
- 目標：`D:\Desktop\TotalCMD\TOTALCMD64.EXE`
- 目標 SHA-256：`570f455917d991d32329005e259653fb4817716f137297ed82389ec920352f99`（10,704,608 bytes；由 REA PE 工具與本機 `sha256sum` 一致觀測）
- 方法：REA `inspect_desktop_application`、`inspect_pe_imports`、`inspect_pe_resources`、`inspect_binary_hardening`、`inspect_pe_overlay`、`identify_native_toolchain`，加上解析安裝目錄內隨附文件（`TOTALCMD.INC`、`KEYBOARD.TXT`、`HISTORY.TXT`、`DEFAULT.BAR`、`TOTALCMD.CHM`）。**未**執行原版程式，**未**進行函式層逆向（本 session 無可用 native 反編譯 provider）。

> 所有結論分三類：**觀測 (observed)**、**推論 (inferred)**、**未知 (unknown)**。以下 Evidence ID 為本次 REA session 的記錄編號；完整證據可在該 session 的 Evidence bundle 取得。

## 1. 安裝目錄盤點

Evidence `ev_cf0b4d3773a2bf1ee7893b6b3c1846908d55acf2d47bfa4f0f2a8b8f4475b3f4`（parent `ev_3e0b556ade4755f9f07f3e7bc2748f44b0a73d96ee1703a8920a94046415cdf7`）

- 觀測：安裝目錄快照共 **325 個檔案**；36 個檔案被探測（probe）、讀取 644,240 bytes；無 probe 失敗、無省略項目。
- 觀測：目錄指紋 `5084bee617c2fb2c98f1650f4ec9899ed5d21c69916f60623f310cd67ba4aa20`（注意：REA 說明此 digest 只涵蓋保留的路徑、省略種類、可用 metadata 與讀取範圍 digest，不是所有檔案內容的完整雜湊）。
- 觀測：1 個 dotnet family candidate：`Plugins/wlx/MarkdownLister/` 下 11 個 PE 宣告了非空 CLI directory（`Markdig.dll`、`MarkdownLister.Core.dll` 等）；只是 header 宣告，CLR 執行與 metadata 有效性未驗證。
- 觀測：目錄中有 `Plugins/wlx/MarkdownLister` 與 `Plugins/wlx/mdview` 兩個 Lister plugin 安裝；`LANGUAGE/` 有多語系 `.LNG/.MNU/.INC`；`FILTER64/` 有音訊 / 視訊 filter DLL；主目錄有封存 / 解壓相關 DLL（`TC7Z64.DLL`、`TCMADM64.EXE`、`UNRAR64.DLL`、`TCZSTD64.DLL`、`TCLZMA64.DLL` 等）。
- 觀測：安裝目錄含 `FreeTrial/`（Rust 原始碼）與 `FreeTrial.exe`，為獨立的前導程式，不屬於原版 Total Commander 本體；不納入重製範圍。
- 限制：此為連續穩定的目錄條目觀測，不是整個目錄的原子快照；未讀取的位元組未知。

## 2. 主程式 PE 概況

### 2.1 匯入表（Evidence `ev_8d1ad7f5ca72bdef3aedb7c271e075abe9258304bff35615e6de322867b7cbdf`，parent `ev_0804aecd01ce480963589dbc0fc3641d58b07801c4fe013648a142dba827db40`)

- 格式：PE32+、machine `0x8664`（AMD64 / x86-64）、bits 64、image base `0x400000`。
- 匯入：**10 個 DLL、760 個函式、0 個 delay import**；imphash（pefile MD5）`0aa1c9e7d97c06db99f68dd42ed92595`。

| DLL | 函式數 |
| --- | ---: |
| `advapi32.dll` | 56 |
| `comctl32.dll` | 20 |
| `comdlg32.dll` | 9 |
| `gdi32.dll` | 122 |
| `imm32.dll` | 4 |
| `kernel32.dll` | 210 |
| `ole32.dll` | 20 |
| `oleaut32.dll` | 17 |
| `shell32.dll` | 23 |
| `user32.dll` | 279 |

- 推論：匯入面集中在傳統 Win32 API（視窗 / 控制項 / GDI / Shell / 通用對話框 / COM），與經典原生 Win32 桌面檔案管理器的架構一致。這些匯入只證明 IAT 宣告，不證明每個 API 在執行期可達或實際被呼叫。

### 2.2 資源（Evidence `ev_d4ef7ebbeb923e25d9e26f80a907634a3c9eb0ce3aebcf01b24926dc2706e6a6`，parent `ev_3d24407b121353dcb6faf7316120bdb2cbf97df3d67964a7284bf28e74f9c674`）

- 觀測：資源目錄 RVA `10260480`、檔案位移 `9943552`、大小 `580884`；共 **528 個資源、539 個 directory entry、62 個 icon group**。
- 資源類型（Windows 標準 ID）：`1`（RT_CURSOR）20、`2`（RT_BITMAP）115、`3`（RT_ICON）210、`5`（RT_DIALOG）7、`6`（RT_STRING）86、`10`（RT_RCDATA）6、`12`（RT_GROUP_CURSOR）20、`14`（RT_GROUP_ICON）62、`16`（RT_VERSION）1、`24`（RT_MANIFEST）1。
- 語言：neutral (0) 133 個、en-US (2055) 395 個。
- 推論：應用程式以 Win32 對話框資源、字串表、點陣圖與大量圖示實作 UI；icon group 數量與工具列 / 按鈕列圖示需求一致。實際載入與 fallback 行為未觀測。
- 注意：RT_VERSION 內容未在此次摘要中展開；版本號「11.58.1」來自 `HISTORY.TXT` 首行與安裝檔案日期，非由本 Evidence 解出。

### 2.3 二進位硬化 / 編譯器旗標（Evidence `ev_cda37217c50cbf214277ea5d4f410a57a10f00648eee959128e0a6916d4db8a5`）

- 觀測（PE header 位移 222 的 `DllCharacteristics`）：`dynamic_base` disabled（bit `0x40` 為 0）、`nx_compat` disabled（`0x100` 為 0）、`high_entropy_va` disabled（`0x20` 為 0）、`force_integrity` disabled（`0x80` 為 0）、`no_seh` disabled（`0x400` 為 0）、`guard_cf` disabled（`0x4000` 為 0）。
- 觀測：`authenticode_present` enabled（security directory address 與 size 均非 0，僅代表表存在，**不驗證**簽章有效性）；`debug_record_present` disabled；無 load configuration directory（CFG instrumented 狀態 unknown）。
- 限制：這是 header / 表格宣告的靜態觀察，不是漏洞可利用性評估，也不代表執行期一定沒有其他保護。

### 2.4 Overlay 與憑證表（Evidence `ev_ff7432cab3ad6b7c6c2696a46d3465e85404df04eaf4af82a349620df8f5a99e`）

- 觀測：`image_end` = 10,695,680，`file_size` = 10,704,608，overlay present；section 8 個全部覆蓋（`.text`、`.data`、`.bss`、`.CRT`、`.idata`、`.rsrc`、`.reloc`、`/4`）；無 header anomaly。
- 觀測：offset 10,695,680 起有 56 bytes 非憑證 overlay，prefix hex `130000002e676e755f64656275676c69`（可讀為 length 0x13 + `gnu_debuglink`），其後含 `C. Ghisler` 等位元組；本工具標為 `unrecognized`。
- 觀測：certificate table 位於 offset 10,695,736、size 8,872（Authenticode 表存在，簽章鏈與 digest 未驗證）。
- 未知：來源與用途無法由 overlay 本身確認；可能是原版簽章 / 除錯標記或本機檔案變體，未執行驗證。

### 2.5 工具鏈辨識（Evidence `ev_e4bac652b00a1fceb8046d2ab082e3a715ec539caefa13796dff2c3f15d5f56a`）

- 觀測：REA 的 Nim / Zig / GHC / OCaml / D / Fortran 標記掃描結果為 `unknown`（`no_markers`），掃描全部 10,704,608 bytes、72,545 個字串、未截斷。
- 限制：只匹配 printable ASCII run，不解析 symbol table，也不搜尋 UTF-16；`unknown` 不代表沒有使用任何語言。
- 結論（未知）：**原始程式語言與編譯器沒有被本次 provider-free 證據確立**；匯入 / 資源型態只支持「原生 Win32 應用」這個推論。

### 2.6 本機檔案觀察（非 REA）

- `TOTALCMD64.EXE.bak` 與 `TOTALCMD64.EXE.ghidra_bak` 皆為 10,705,576 bytes、SHA-256 `3c3858615480ac9f572f80711ab8b040e11442a1063e580a4800456043ca7836`；與目前 `TOTALCMD64.EXE`（10,704,608 bytes、`570f...`）**不相同**（大小差 968 bytes）。
- 兩份備份的內容與 behavior 未分析；本專案的行為對照以目前 `TOTALCMD64.EXE` 與其隨附文件為準。
- `HISTORY.TXT` 首行：`29.10.26 Release Total Commander 11.58.1 official release`（出貨文件文字，非獨立版本驗證）。
- 未執行原版 `TOTALCMD64.EXE`；本文不聲稱任何執行期時序、視窗行為或 API 呼叫次數。

## 3. 出貨文件盤點（功能面證據）

以下是由安裝目錄文字 / 說明檔直接計數的觀測，非反編譯結果：

| 來源 | 觀測 |
| --- | --- |
| `TOTALCMD.INC` | 23 個分類區段（含 1 個空的分類 `Commands with Parameters`），共 **594 個 `cm_*` 指令** |
| `KEYBOARD.TXT` | 188 行鍵盤對應說明，涵蓋 F1-F12、Ctrl / Alt / Shift 組合、數字鍵台選取、命令列編輯鍵 |
| `TOTALCMD.CHM` | 用 7-Zip 解出 268 個成員，其中 **213 個 HTML 主題**（含 `about_box`、`add_filelist`、`add_cmdline`、`commandlineparameters` 等） |
| `DEFAULT.BAR` | INI 文字按鈕列，`Buttoncount=26`，`cmdN=` 指向 `cm_*` 指令或外部程式（如 `notepad.exe`） |
| `LANGUAGE/` | 多國語系 `.LNG`、`.MNU`、`.INC`（繁中 `WCMD_TW.*`、簡中 `WCMD_CHN.*` 等） |
| `Plugins/wlx/` | 已安裝 `mdview`、`MarkdownLister`（C#/.NET + WebView2）兩個 Lister 外掛 |

`TOTALCMD.INC` 分類與指令數：

| 分類 | 指令數 | 分類 | 指令數 |
| --- | ---: | --- | ---: |
| Source | 22 | File Operations | 37 |
| Left | 24 | Right | 24 |
| Configuration | 36 | Network | 6 |
| Misc | 33 | Parallel Port | 3 |
| Print | 3 | Mark | 46 |
| Security | 3 | Clipboard | 15 |
| FTP | 9 | Navigation | 37 |
| Help | 6 | Window | 4 |
| Command Line | 7 | Tools | 15 |
| View | 51 | User | 10 |
| Tabs | 69 | Sorting | 44 |
| Custom Column Views | 49 | View Modes | 41 |
| Commands with Parameters | 0 | **總計** | **594** |

> 詳細分類與 MVP 覆蓋狀態見 [`features.md`](features.md)。這些 `cm_*` 指令名稱屬於介面識別字；本專案未複製原版說明文字、圖示或二進位資源。

## 4. 由證據得到的重製設計含意

**推論（非原版內部事實）**：

1. 功能面非常廣（594 個指令、69 個分頁指令、51 個檢視指令、49 個自訂欄位指令）；以「核心雙面板 + 分頁 + 選取 + 檔案操作 + 命令列 + 設定」作為第一個可用的垂直切片是合理的。
2. 鍵盤操作是主要互動模型（`KEYBOARD.TXT` 188 行）；MVP 直接對應 F3-F8、Insert/Space、Tab、Backspace、Ctrl+Tab、Alt+F1/F2 等核心鍵。
3. 進階功能多數可獨立模組化（封存外掛、FTP、同步、比較、自訂欄位、檢視模式），不应綁死在 UI 層；因此本專案把檔案系統 / 操作邏輯集中在 `src/core`，便於之後替換 UI 或加入背景工作者。
4. 原版為原生 Win32；本專案 MVP 使用 Rust + `eframe/egui`（wgpu）以快速得到可操作、可測試的雙面板 UI，這是**設計選擇**而非對原版內部架構的聲明。若之後需要原生 Win32 控制項外觀 / Shell 整合，`core` 模組可原樣重用。

## 5. 限制與未知（本次分析邊界）

- **無函式層反編譯**：本 session REA 回報 `ghidra` 為 `unavailable (not_configured)`、`ida` 為 `invalid configuration (REA_IDA_MCP_CONFIG 未設定)`、`hopper` / `kuna` 為 `unsupported_host`。因此沒有 function pseudocode、call graph、字串 xrefs 或 dialog proc 細節可引用。
  - 本機其實已有 `D:\Tools\ghidra_12.1.3_PUBLIC` 與 JDK 25；若需要函式層分析，下一步是替 REA 設定 `GHIDRA_INSTALL_DIR` 後重開 MCP，再以 `open_binary` 分析。是否要以 Ghidra 深入特定功能（例如 `wincmd.ini` 解析、對話框資源、外掛 ABI）可依需求再決定。
- **未觀測原版執行期**：沒有啟動 `TOTALCMD64.EXE`，也沒有錄製 UI / 檔案操作 / 登錄檔 / INI 寫入行為。
- **未驗證 Authenticode 簽章**、憑證鏈、digest 覆蓋；只觀測到 certificate table 存在。
- **未展開** RT_VERSION 與 528 個資源的內容；未分析 `TOTALCMD.CHM` 全部 213 個主題的內文（只盤點主題清單與統計）。
- **未分析** 安裝目錄所有 DLL / 外掛（`TC7Z64.DLL`、`WCMICONS.DLL`、`Plugins/wlx/*` 等）的匯出表與 ABI。
- **recreate 的行為來源**：MVP 行為主要依照 `KEYBOARD.TXT` / `TOTALCMD.INC` / 公開的 orthodox file manager 慣例與本專案設計選擇；不是對原版二進位邏輯的逐行複製。

## 6. 建議的後續證據工作（依需求排序）

1. **若需要對標原始 UI / 行為**：在隔離環境執行原版（或使用現有安裝）擷取視窗樹、對話框、快捷鍵與 `wincmd.ini` 寫入，建立 runtime evidence。
2. **若需要函式層理解**：設定 REA 的 Ghidra provider（JDK 25 + Ghidra 12.1.3 已存在本機），先分析 dialog / INI / 檔案操作相關字串 xrefs，而非一次 decompile 全部。
3. **外掛 ABI**：以文件 `TOTALCMD.CHM` 的外掛章節 + 既有 `mdview` / `MarkdownLister` 原始碼（`D:\Git\mdview-for-Total-Commander`）對照 WLX 介面；這部分不需要 decompile 主程式。
4. **封存 / 壓縮**：以公開格式規範（ZIP / 7z / RAR / zstd）實作，不需要複製原版 DLL。
